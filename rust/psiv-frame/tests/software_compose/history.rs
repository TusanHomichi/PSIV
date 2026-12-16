use super::*;

#[test]
fn strict_refusals_catch_stale_history_undecoded_surfaces_and_clean_recovery() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());

    // 1. Unobserved PresentationState before enter_field is refused.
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

    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("synced state composes");

    // 2. Mid-tick (begin_tick without observe_frame) is refused.
    let token = state.begin_tick(Some(session.activity()));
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
    let frame = session.frame(Pad::NEUTRAL);
    let _ = state.observe_frame(token, &session, frame, &assets);

    // 3. Undecoded panel (ID 0x9999):
    //    - Staged pre-DMA: NOT refused (invisible until DMA).
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelCreate(0x9999)],
    );
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("unstaged-DMA undecoded panel does not fail");

    //    - Destroyed before DMA: still NOT refused.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelDestroyLast, SceneOp::DmaPlanes],
    );
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("destroyed-before-DMA undecoded panel does not fail");

    //    - Committed by DMA: REFUSED with Unsupported::Art.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelCreate(0x9999), SceneOp::DmaPlanes],
    );
    assert!(matches!(
        renderer.compose_frame(&state, &mut caches, &session, &overlay, RenderOptions::default()),
        Err(Unsupported::Art(ref msg)) if msg.contains("0x9999")
    ));

    //    - Cleared by PanelDestroyAll: recovers cleanly!
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelDestroyAll],
    );
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("clearing missing panel restores composition");

    // 4. Plane-A picture staged without prerequisite LoadArt: refused after DMA,
    //    recovered on ReloadMapChunks.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: 0x0012_3400,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
        ],
    );
    assert!(matches!(
        renderer.compose_frame(&state, &mut caches, &session, &overlay, RenderOptions::default()),
        Err(Unsupported::Art(ref msg)) if msg.contains("0x123400")
    ));
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::Presentation(PresentationOp::ReloadMapChunks)],
    );
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("ReloadMapChunks clears missing picture refusal");

    // 5. Missing DrawTextToPlane tree entry committed by DMA: refused, then
    //    recovered by ClearPlanes + DmaPlanes.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::DrawTextToPlane {
                entry: 255,
                plane: 0xFFFF_8000,
                vram: 0x0040,
            },
            SceneOp::DmaPlanes,
        ],
    );
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default()
        ),
        Err(Unsupported::Art(_))
    ));
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::Presentation(PresentationOp::ClearPlanes),
            SceneOp::DmaPlanes,
        ],
    );
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("ClearPlanes + DmaPlanes clears missing text refusal");

    // 6. Advancing session without observing is refused immediately!
    let _skipped = session.frame(Pad::NEUTRAL);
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
}

#[test]
fn reload_pack_overlay_swap_and_skipped_draws_leave_no_stale_layers() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session_a, renderer, mut caches_a, mut state_a) =
        load_host(scratch.path(), true, BTreeMap::new());
    let (_overlay_b, assets_b, mut session_b, _renderer_b, mut caches_b, mut state_b) =
        load_host(scratch.path(), true, BTreeMap::new());

    let _ = state_a.enter_field(&session_a);
    let _ = state_b.enter_field(&session_b);

    // Caller A draws every tick; caller B skips all intermediate draws.
    for _ in 0..24 {
        let _ = state_a.step(&mut session_a, Pad::NEUTRAL, &assets);
        let _ = state_b.step(&mut session_b, Pad::NEUTRAL, &assets_b);
        let _ = renderer
            .compose_frame(
                &state_a,
                &mut caches_a,
                &session_a,
                &overlay,
                RenderOptions::default(),
            )
            .unwrap();
    }
    let a = renderer
        .compose_frame(
            &state_a,
            &mut caches_a,
            &session_a,
            &overlay,
            RenderOptions::default(),
        )
        .unwrap();
    let b = renderer
        .compose_frame(
            &state_b,
            &mut caches_b,
            &session_b,
            &overlay,
            RenderOptions::default(),
        )
        .unwrap();
    assert_eq!(a, b, "skipped draws must produce bit-identical frames");

    // Show panel 1, verify residency, then reload_pack -> zero stale layers.
    send_scene_ops(
        &mut state_a,
        &session_a,
        &assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );
    let with_panel = renderer
        .compose_frame(
            &state_a,
            &mut caches_a,
            &session_a,
            &overlay,
            RenderOptions::default(),
        )
        .unwrap();
    assert_eq!(with_panel.pixel(15, 15), Some([200, 40, 40]));
    assert_eq!(caches_a.residency().panels.images, 1);

    let tick_before = state_a.tick();
    let _ = state_a.reload_pack(&session_a, false, &overlay, Stage::default());
    caches_a.invalidate();
    let after_reload = renderer
        .compose_frame(
            &state_a,
            &mut caches_a,
            &session_a,
            &overlay,
            RenderOptions::default(),
        )
        .unwrap();
    assert_eq!(state_a.tick(), tick_before);
    assert_eq!(after_reload, a, "reload_pack must clear stale panel pixels");
    assert_eq!(caches_a.residency().panels.images, 0);

    // Mod overlay swap replacing panel 1's PNG automatically invalidates caches.
    send_scene_ops(
        &mut state_a,
        &session_a,
        &assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );
    let base_panel = renderer
        .compose_frame(
            &state_a,
            &mut caches_a,
            &session_a,
            &overlay,
            RenderOptions::default(),
        )
        .unwrap();
    assert_eq!(base_panel.pixel(15, 15), Some([200, 40, 40]));

    let mod_dir = psiv_testkit::scratch_dir("compose-mod-overlay");
    psiv_testkit::editable_copy(scratch.path(), mod_dir.path());
    let mod_panel1 = rect_indexed_png(
        WIDTH as u32,
        HEIGHT as u32,
        Rect::new(10, 10, 80, 40),
        1,
        [20, 220, 230],
        255,
    );
    std::fs::write(mod_dir.join("presentation/panel_1.png"), mod_panel1).unwrap();
    let mod_overlay = PackOverlay::base(mod_dir.path());
    let mod_panel = renderer
        .compose_frame(
            &state_a,
            &mut caches_a,
            &session_a,
            &mod_overlay,
            RenderOptions::default(),
        )
        .unwrap();
    assert_eq!(
        mod_panel.pixel(15, 15),
        Some([20, 220, 230]),
        "switching PackOverlay must invalidate panel cache and draw mod art"
    );
}

fn settled_host(
    pack_root: &std::path::Path,
    enable_battles: bool,
) -> (
    PackOverlay,
    SandboxPictures,
    Session,
    Renderer,
    RenderCaches,
    PresentationState,
) {
    let (overlay, assets, mut session, renderer, caches, mut state) =
        load_host(pack_root, enable_battles, BTreeMap::new());
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    (overlay, assets, session, renderer, caches, state)
}

#[test]
fn malformed_overlay_manifest_refuses_repeated_attempts_and_recovers_on_restore() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, session, renderer, mut caches, mut state) =
        settled_host(scratch.path(), false);

    let baseline = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("base synthetic pack composes");

    let mod_dir = psiv_testkit::scratch_dir("compose-malformed-manifest");
    psiv_testkit::editable_copy(scratch.path(), mod_dir.path());
    let mod_panel1 = rect_indexed_png(
        WIDTH as u32,
        HEIGHT as u32,
        Rect::new(10, 10, 80, 40),
        1,
        [20, 220, 230],
        255,
    );
    std::fs::write(mod_dir.join("presentation/panel_1.png"), mod_panel1).unwrap();
    let manifest_path = mod_dir.join("presentation/panels.json");
    let valid_manifest = std::fs::read(&manifest_path).expect("valid manifest reads");
    std::fs::write(&manifest_path, b"{ malformed panels manifest").unwrap();
    let mod_overlay = PackOverlay::base(mod_dir.path());

    // Two identical attempts against the malformed overlay must both fail;
    // publishing `overlay_key` before reading `panels.json` would let the
    // second attempt skip `configure` and succeed on a broken cache.
    for attempt in 1..=2 {
        let result = renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &mod_overlay,
            RenderOptions::default(),
        );
        assert!(
            matches!(result, Err(Unsupported::Art(ref msg)) if msg.contains("panels.json")),
            "attempt {attempt} with malformed panels.json must fail, got {result:?}"
        );
    }

    // Restoring the valid manifest in place must recover on the same overlay
    // and re-register panel metadata so mod panel 1 renders cleanly.
    std::fs::write(&manifest_path, valid_manifest).unwrap();
    let recovered = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &mod_overlay,
            RenderOptions::default(),
        )
        .expect("restoring valid panels.json recovers composition");
    assert_eq!(recovered, baseline);

    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );
    let with_panel = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &mod_overlay,
            RenderOptions::default(),
        )
        .expect("restored manifest registers panel 1");
    assert_eq!(with_panel.pixel(15, 15), Some([20, 220, 230]));
    assert_eq!(caches.residency().panels.images, 1);
}

#[test]
fn reload_pack_clears_active_poison_flash_before_next_tick() {
    use psiv_core::RetailSlot;
    use psiv_core::battle::status;

    let scratch = build_synthetic_pack(false);
    let map_path = scratch.join("maps/010_SandboxTown.json");
    let mut map: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    map["flags"]["poison"] = json!(1);
    std::fs::write(&map_path, serde_json::to_vec_pretty(&map).unwrap()).unwrap();

    // Seat Robin via battles so SRAM snapshot carries live stats, then boot a
    // poisoned party on the poison-flagged sandbox map to drive a real flash.
    let (overlay, assets, seed_session, renderer, mut caches, mut state) =
        load_host(scratch.path(), true, BTreeMap::new());
    let sram = seed_session
        .snapshot_sram_bytes()
        .expect("seed snapshot encodes");
    let mut poisoned_save = RetailSlot::from_bytes(&sram, 0)
        .expect("seed snapshot validates")
        .decode()
        .expect("seed snapshot decodes");
    let leader = poisoned_save.snapshot.characters[0]
        .as_mut()
        .expect("leader stats seated");
    assert!(leader.curr_hp > 1, "leader must survive one poison tick");
    leader.status |= status::POISONED;

    let poisoned_data = GameData::load(scratch.path()).expect("pack data loads");
    let mut poisoned_session = Session::start(poisoned_data)
        .from_save(poisoned_save)
        .expect("poisoned session boots");

    let _ = state.enter_field(&poisoned_session);
    for _ in 0..20 {
        let _ = state.step(&mut poisoned_session, Pad::NEUTRAL, &assets);
    }

    // Walk south on open floor until the 4th completed step triggers a real
    // retail `FieldPoisonFlash` event.
    let mut flashed = false;
    for _ in 0..80 {
        let effects = state.step(&mut poisoned_session, Pad::new(Button::Down), &assets);
        if effects.poison_flashed {
            flashed = true;
            break;
        }
    }
    assert!(flashed, "poisoned party must fire a real FieldPoisonFlash");
    for style in [PresentationStyle::Retail, PresentationStyle::ReduceFlashes] {
        let overlays = state.display_overlays(&poisoned_session, style);
        assert_eq!(overlays.poison_flash, Some(poison_flash_color(style)));
        assert_eq!(overlays.display_off, None);
    }
    assert_ne!(
        poisoned_session.runtime().state().cell(),
        seed_session.runtime().state().cell()
    );
    assert!(
        state.display().poison_flash(),
        "poison flash must be active on the triggering tick"
    );
    let flash_frame = renderer
        .compose_frame(
            &state,
            &mut caches,
            &poisoned_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("poison flash frame composes");
    assert_eq!(flash_frame.pixel(160, 112), Some([255, 0, 0]));

    // Hot-reload onto a fresh unpoisoned session on the exact same tick (before
    // the next `begin_tick`): the retained poison flash must clear immediately.
    let fresh_data = GameData::load(scratch.path()).expect("fresh pack data loads");
    let mut fresh_session = Session::start(fresh_data)
        .field()
        .expect("fresh session boots");
    let tick_before = state.tick();
    let _ = state.reload_pack(&fresh_session, false, &overlay, Stage::default());
    caches.invalidate();

    assert_eq!(state.tick(), tick_before);
    assert!(
        !state.display().poison_flash(),
        "reload_pack must clear an active poison flash before the next tick"
    );
    assert!(state.display().transition().is_none());
    assert_eq!(
        state
            .display_overlays(&fresh_session, PresentationStyle::Retail)
            .poison_flash,
        None
    );
    let after_reload = renderer
        .compose_frame(
            &state,
            &mut caches,
            &fresh_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("reloaded fresh session composes before next tick");
    let after_reload_reduced = renderer
        .compose_frame(
            &state,
            &mut caches,
            &fresh_session,
            &overlay,
            RenderOptions {
                style: PresentationStyle::ReduceFlashes,
                debug_camp_receipt: None,
            },
        )
        .expect("reloaded fresh session composes under ReduceFlashes");
    assert_ne!(
        after_reload, flash_frame,
        "reloaded fresh session must not draw the stale red poison flash"
    );
    assert_eq!(
        after_reload, after_reload_reduced,
        "fresh session without an active flash must match across styles"
    );

    // Positive control: the following observed tick also composes cleanly.
    let _ = state.step(&mut fresh_session, Pad::NEUTRAL, &assets);
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &fresh_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("tick after reload composes");
}

#[test]
fn missing_visible_foreground_is_refused_over_title_and_static_battle_fixture() {
    use psiv_frame::battle::setup::BattleSetup;
    use psiv_runtime::BattleStart;

    let scratch = build_synthetic_pack(false);
    let (overlay, assets, session, renderer, mut caches, mut state) =
        settled_host(scratch.path(), true);
    let files = BattleFiles::load_overlay(&overlay).expect("battle files load");
    let setup = BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0))
        .expect("battle setup builds");

    // 1. Static battle fixture branch: DMA-visible missing panel or unresolved
    //    text must force an explicit error rather than being silently ignored.
    for (label, missing_ops, clear_ops) in [
        (
            "unregistered panel",
            vec![SceneOp::PanelCreate(0x9999), SceneOp::DmaPlanes],
            vec![SceneOp::PanelDestroyAll],
        ),
        (
            "unresolved text",
            vec![
                SceneOp::DrawTextToPlane {
                    entry: 255,
                    plane: 0xFFFF_8000,
                    vram: 0x0040,
                },
                SceneOp::DmaPlanes,
            ],
            vec![
                SceneOp::Presentation(PresentationOp::ClearPlanes),
                SceneOp::DmaPlanes,
            ],
        ),
    ] {
        send_scene_ops(&mut state, &session, &assets, missing_ops);
        assert!(
            !state.missing_visible_panels().is_empty() || state.missing_visible_text(),
            "{label} must be DMA-visible before installing battle fixture"
        );
        assert!(state.panels().visible().is_empty());
        assert!(
            !state
                .text_plane()
                .has_visible_content(state.flight_caption())
        );

        state
            .begin_battle_fixture(&assets, Some(&session), &setup, setup.command_idle_view())
            .expect("static fixture binds");
        assert!(state.battle_active());
        assert!(state.is_synced_with(&session));

        let result = renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        );
        assert!(
            matches!(result, Err(Unsupported::Overlay(_) | Unsupported::Art(_))),
            "missing DMA-visible {label} above static battle fixture must fail, got {result:?}"
        );

        send_scene_ops(&mut state, &session, &assets, clear_ops);
        assert!(state.missing_visible_panels().is_empty());
        assert!(!state.missing_visible_text());
        state
            .begin_battle_fixture(&assets, Some(&session), &setup, setup.command_idle_view())
            .expect("clean static fixture binds");
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("static battle fixture composes once missing foreground is cleared");
    }

    // 2. Title branch: the same DMA-visible missing foreground layers must not
    //    be silently dropped when returning to title without `take_down_for_title`.
    for (label, missing_ops) in [
        (
            "unregistered panel",
            vec![SceneOp::PanelCreate(0x9999), SceneOp::DmaPlanes],
        ),
        (
            "unresolved text",
            vec![
                SceneOp::DrawTextToPlane {
                    entry: 255,
                    plane: 0xFFFF_8000,
                    vram: 0x0040,
                },
                SceneOp::DmaPlanes,
            ],
        ),
    ] {
        let (overlay, assets, mut session, renderer, mut caches, mut state) =
            settled_host(scratch.path(), false);
        send_scene_ops(&mut state, &session, &assets, missing_ops);
        assert!(
            !state.missing_visible_panels().is_empty() || state.missing_visible_text(),
            "{label} must be DMA-visible before entering title"
        );
        session.start_title();
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        assert!(session.title().is_some());
        assert!(!state.battle_active());
        assert!(state.is_synced_with(&session));

        let result = renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        );
        assert!(
            matches!(result, Err(Unsupported::Overlay(_) | Unsupported::Art(_))),
            "missing DMA-visible {label} above title must fail, got {result:?}"
        );

        let _ = state.take_down_for_title();
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("title composes cleanly after take_down_for_title");
    }
}
