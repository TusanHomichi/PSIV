//! Exercise observed flights and landings with the MIT sandbox pack (#886).
//!
//! Event $8011 stages a panel and dialogue, clears the planes, then runs the
//! captioned planet screen. A successful map change removes the caption.
//! A missing target leaves the caption behind the disabled display.
//!
//! Check coverage while the lower layers are hidden, refusal when visible,
//! and the place-name window after FieldReload. Also check the independent
//! text rasterizer and standalone field renderers.

#[path = "support/sprite_lines.rs"]
mod sprite_lines;

#[path = "software_compose_flight/fixture.rs"]
mod fixture;

use std::collections::BTreeMap;

use psiv_core::SceneOp;
use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::display::{PresentationStyle, cram_transition_color};
use psiv_frame::presenter::{HostEffects, PresentationState};
use psiv_frame::scene::planes::{PlaneResidency, PlaneStatus};
use psiv_frame::software::{RenderCaches, RenderOptions, Renderer, Unsupported};
use psiv_frame::text_plane::TextPlaneRenderer;
use psiv_frame::{Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Frame as RuntimeFrame, Pad, RetailPace, RuntimeEvent, Session};

use fixture::{
    SYNTH_BACKDROP_WORD, SYNTH_CAPTION, add_arrival_travel, add_launch_assets,
    add_live_cram_and_pal_init, add_ship_menu, add_target_map, arrival_scene_program,
    session_on_town,
};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

fn f32_rgba_to_u8(color: [f32; 4]) -> [u8; 4] {
    color.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
}

fn assert_solid_covered(frame: &Frame, expected: [u8; 3], label: &str) {
    frame.covered(FULL).expect(label);
    for (at, pixel) in frame.rgb().as_chunks::<3>().0.iter().enumerate() {
        assert_eq!(
            *pixel,
            expected,
            "{label}: pixel ({}, {}) mismatch",
            at % WIDTH,
            at / WIDTH
        );
    }
}

#[track_caller]
fn assert_observed(effects: HostEffects) {
    assert!(effects.errors.is_empty(), "{:?}", effects.errors);
}

fn observe_synthetic_events(
    state: &mut PresentationState,
    session: &Session,
    assets: &PackOverlay,
    events: Vec<RuntimeEvent>,
) {
    let token = state.begin_tick(Some(session.activity()));
    let mut frame = RuntimeFrame::default();
    frame.events = events;
    assert_observed(state.observe_synthetic_frame(token, session, frame, assets));
}

#[test]
fn compose_frame_composes_post_reload_arrival_with_exact_layer_order_and_refusals() {
    let scratch = psiv_testkit::scratch_dir("compose-flight-arrival");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    add_ship_menu(scratch.path(), false);
    add_arrival_travel(scratch.path());

    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();
    let mut caches = RenderCaches::load(&data, &overlay).unwrap();
    let mut sparse = RenderCaches::load(&data, &overlay).unwrap();

    let mut scenes = BTreeMap::new();
    scenes.insert(0x80F0u16, arrival_scene_program());
    let mut session = session_on_town(data, scenes);
    let mut state = PresentationState::default();
    assert_observed(state.enter_field(&session));

    for _ in 0..10 {
        assert_observed(state.step(&mut session, Pad::NEUTRAL, &overlay));
    }
    assert!(session.debug_start_event(0x80F0));

    let mut saw_arrival = false;
    for _ in 0..200 {
        assert_observed(state.step(&mut session, Pad::NEUTRAL, &overlay));
        if session
            .flight_view()
            .and_then(|v| v.arrival.as_deref())
            .is_some()
        {
            saw_arrival = true;
            break;
        }
    }
    assert!(
        saw_arrival,
        "zero-return cutscene must reach PlaceNameWindow"
    );
    assert_eq!(
        session.flight_view().and_then(|v| v.arrival.as_deref()),
        Some("SANDBOX")
    );
    assert_eq!(state.flight_caption(), None);

    // 1. Standalone Renderer::render still refuses flight mode.
    assert_eq!(renderer.render(&session), Err(Unsupported::Mode("flight")));

    // 2. compose_frame produces full 320x224 coverage matching render_field
    //    and is invariant across repeated and skipped draws.
    let composed = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("post-reload arrival composes cleanly");
    composed.covered(FULL).unwrap();

    let repeat = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("repeated draw succeeds");
    assert_eq!(composed, repeat);

    let field = state
        .animated_field(&session)
        .expect("observed field active");
    let via_render_field = renderer.render_field(&field, &overlay).unwrap();
    assert_eq!(composed, via_render_field);

    // Arrival window rect (x = 3*8 = 24, y = 12*8 = 96, width = 13*8 = 104, height = 24)
    // differs from the bare reloaded field layer underneath.
    let base_layer = field.field_layer(&overlay).unwrap();
    assert_ne!(composed.pixel(32, 104), base_layer.pixel(32, 104));

    // Skip-draw invariance: stepping without drawing, then drawing once, matches
    // drawing on every tick.
    let mut latest = None;
    for _ in 0..2 {
        assert_observed(state.step(&mut session, Pad::NEUTRAL, &overlay));
        let frame = renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .unwrap();
        frame.covered(FULL).unwrap();
        latest = Some(frame);
    }
    let after_two_skips = renderer
        .compose_frame(
            &state,
            &mut sparse,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .unwrap();
    assert_eq!(Some(&after_two_skips), latest.as_ref());

    // 3. Layer order: CoverPlane::Scene (z = 600, opaque black at age 0 of
    //    SceneFadeIn) sits BELOW DestinationScreen arrival (z = 1000).
    observe_synthetic_events(
        &mut state,
        &session,
        &overlay,
        vec![RuntimeEvent::ScenePresentation {
            panel_dialogue_mode: false,
            op: SceneOp::FadeIn,
        }],
    );
    let under_scene_cover = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("opaque SceneFadeIn sits beneath arrival window");
    under_scene_cover.covered(FULL).unwrap();
    // Outside the arrival window: solid black from z = 600 cover.
    assert_eq!(under_scene_cover.pixel(0, 0), Some([0, 0, 0]));
    // Inside the arrival window: arrival window draws un-darkened over z = 600.
    assert_eq!(
        under_scene_cover.pixel(32, 104),
        after_two_skips.pixel(32, 104)
    );
    assert_ne!(under_scene_cover.pixel(32, 104), Some([0, 0, 0]));

    // 4. Poison flash during arrival is strictly refused.
    observe_synthetic_events(
        &mut state,
        &session,
        &overlay,
        vec![RuntimeEvent::FieldPoisonFlash],
    );
    assert_eq!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Overlay(
            "a destination screen during a poison flash"
        ))
    );

    // 5. Stale/unobserved session refuses with Unsupported::Stage.
    let _ = session.frame(Pad::NEUTRAL);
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

    // 6. Missing place-window record refuses with Unsupported::Art.
    let missing_pw = psiv_testkit::scratch_dir("compose-flight-arrival-no-pw");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), missing_pw.path());
    add_ship_menu(missing_pw.path(), true);
    add_arrival_travel(missing_pw.path());
    let missing_overlay = PackOverlay::base(missing_pw.path());
    let missing_data = GameData::load(missing_pw.path()).unwrap();
    let missing_renderer = Renderer::load(&missing_data, &missing_overlay).unwrap();
    let mut missing_caches = RenderCaches::load(&missing_data, &missing_overlay).unwrap();
    let mut missing_scenes = BTreeMap::new();
    missing_scenes.insert(0x80F0u16, arrival_scene_program());
    let mut missing_session = session_on_town(missing_data, missing_scenes);
    let mut missing_state = PresentationState::default();
    assert_observed(missing_state.enter_field(&missing_session));
    assert!(missing_session.debug_start_event(0x80F0));
    for _ in 0..200 {
        assert_observed(missing_state.step(&mut missing_session, Pad::NEUTRAL, &missing_overlay));
        if missing_session
            .flight_view()
            .and_then(|v| v.arrival.as_deref())
            .is_some()
        {
            break;
        }
    }
    assert!(matches!(
        missing_renderer.compose_frame(
            &missing_state,
            &mut missing_caches,
            &missing_session,
            &missing_overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Art(_))
    ));
}

#[test]
fn compose_frame_live_cram_inflight_composes_display_off_and_refuses_exposed_planet_screen() {
    check_live_flight(true);
}

#[test]
fn flight_retains_its_covered_caption_when_the_target_map_is_missing() {
    check_live_flight(false);
}

fn check_live_flight(with_target: bool) {
    let scratch = psiv_testkit::scratch_dir("compose-flight-live");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    add_ship_menu(scratch.path(), false);
    add_live_cram_and_pal_init(scratch.path());
    if with_target {
        add_target_map(scratch.path());
    }
    sprite_lines::set_sprite_cram_lines(scratch.path());

    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();
    let mut caches = RenderCaches::load(&data, &overlay).unwrap();

    let mut session = session_on_town(data, BTreeMap::new());
    let battle_files = BattleFiles::load_overlay(&overlay).unwrap();
    session.enable_battles(&battle_files).unwrap();
    let mut state = PresentationState::default();
    assert!(state.configure_manifest(&overlay).is_empty());
    assert_observed(state.enter_field(&session));

    // Populate `TextPlaneRenderer` residency first via synthetic `RunText2` so
    // we can verify residency drops once `InitVramAndCram` clears `TextPlane`,
    // even while `flight_caption` later becomes `Some(_)`.
    observe_synthetic_events(
        &mut state,
        &session,
        &overlay,
        vec![
            RuntimeEvent::ScenePresentation {
                panel_dialogue_mode: false,
                op: SceneOp::SetDialogueTree(0x0015_0000),
            },
            RuntimeEvent::ScenePresentation {
                panel_dialogue_mode: false,
                op: SceneOp::SetTextColour { colour: 0x0EEE },
            },
            RuntimeEvent::ScenePresentation {
                panel_dialogue_mode: false,
                op: SceneOp::DrawTextToPlane {
                    entry: 0,
                    plane: 0xFFFF_8000,
                    vram: 0x0500,
                },
            },
            RuntimeEvent::ScenePresentation {
                panel_dialogue_mode: false,
                op: SceneOp::DmaPlanes,
            },
        ],
    );
    let _ = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("RunText2 frame composes");
    assert!(
        caches.residency().text.surface_bytes > 0,
        "RunText2 populated text-plane residency before flight"
    );

    // Start `$8011` (`Cutscene_DarkForce1Defeated`), which enters
    // `with_planet_screen!`: InitVramAndCram -> SetWorldIndex(3) ->
    // FlightPlanet -> SetTextColour { 0 } -> FadeIn -> WaitFrames(191) ->
    // SetTextColour { 0xEEE } -> WaitFrames(109) -> FadeOut.
    assert!(session.debug_start_event(0x8011));
    let mut pace = RetailPace::default();

    let mut display_off_without_caption = 0usize;
    let mut display_off_with_caption_pre_fadein = 0usize;
    let mut exposed_with_caption_refused = 0usize;
    let mut display_off_with_caption_post_fadeout = 0usize;
    let mut saw_visible_phase = false;
    let mut checked_standalone = false;
    let mut launch_panel_seen = false;
    let mut landed = false;
    let mut refused_target = false;

    for _ in 0..900 {
        let token = state.begin_tick(Some(session.activity()));
        let frame = pace.field_frame(&mut session);
        let missing = frame
            .events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::UnpackedTarget { map } if map.0 == 0x18e));
        let effects = state.observe_frame(token, &session, frame, &overlay);
        if missing {
            assert!(!with_target && saw_visible_phase && !refused_target);
            assert_eq!(
                effects.errors,
                ["transition target 0x18e is not in the pack"]
            );
            refused_target = true;
        } else {
            assert_observed(effects);
        }

        let Some(flight) = session.flight_view() else {
            launch_panel_seen |= state.panels().visible() == [0x8E];
            if saw_visible_phase {
                assert!(with_target);
                assert_eq!(session.runtime().map_id().0, 0x18e);
                assert_eq!(state.flight_caption(), None);
                landed = true;
                break;
            }
            continue;
        };
        assert!(launch_panel_seen && state.panels().visible().is_empty());
        let cram = session.runtime().cram();
        assert!(cram.live, "sandbox map has live CRAM shadow");

        // Standalone renderers still strictly refuse all in-flight ticks.
        if !checked_standalone && flight.caption.is_some() && !cram.display {
            assert_eq!(renderer.render(&session), Err(Unsupported::Mode("flight")));
            let field = state.animated_field(&session).expect("field sampled");
            assert_eq!(
                renderer.render_field(&field, &overlay),
                Err(Unsupported::Mode("flight"))
            );
            checked_standalone = true;
        }

        if !cram.display {
            let expected_rgb = cram_rgb(cram.words[0]);
            let frame = renderer
                .compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    RenderOptions::default(),
                )
                .expect("display_off (z = 1002) composes cleanly over in-flight");
            assert_solid_covered(&frame, expected_rgb, "in-flight display_off");
            // TextPlaneRenderer residency stays dropped while RunText2 is empty.
            assert_eq!(caches.residency().text, PlaneResidency::default());

            if flight.caption.is_none() {
                assert_eq!(
                    expected_rgb,
                    cram_rgb(SYNTH_BACKDROP_WORD),
                    "FlightPlanet setup display_off must use live CRAM[0], not fallback black"
                );
                display_off_without_caption += 1;
            } else if !saw_visible_phase {
                assert_eq!(state.flight_caption(), Some(SYNTH_CAPTION));
                display_off_with_caption_pre_fadein += 1;
            } else {
                assert_eq!(state.flight_caption(), Some(SYNTH_CAPTION));
                display_off_with_caption_post_fadeout += 1;
                // This display-off frame just composed. Even full occlusion
                // cannot certify it again after an unobserved session step.
                let _ = session.frame(Pad::NEUTRAL);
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
                break;
            }
        } else {
            saw_visible_phase = true;
            assert_eq!(flight.caption.as_deref(), Some(SYNTH_CAPTION));
            assert_eq!(state.flight_caption(), Some(SYNTH_CAPTION));
            // Lower planet planes (`loc_643B8`/`loc_644AE`/`Camera_X_Pos_FG`)
            // are unmodelled: must strictly refuse rather than fabricate coverage.
            assert_eq!(
                renderer.compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    RenderOptions::default(),
                ),
                Err(Unsupported::Mode("flight"))
            );
            exposed_with_caption_refused += 1;
        }
    }

    assert!(
        display_off_without_caption >= 20,
        "expected FlightPlanet setup ticks under display_off, got {display_off_without_caption}"
    );
    assert!(
        display_off_with_caption_pre_fadein >= 1,
        "expected pre-FadeIn captioned display_off ticks, got {display_off_with_caption_pre_fadein}"
    );
    assert!(
        exposed_with_caption_refused >= 300,
        "expected visible planet-screen ticks to stay refused, got {exposed_with_caption_refused}"
    );
    assert_eq!(landed, with_target);
    assert_eq!(refused_target, !with_target);
    assert_eq!(
        display_off_with_caption_post_fadeout,
        usize::from(!with_target)
    );
    assert!(checked_standalone);
}

#[test]
fn compose_frame_unlit_inflight_respects_scene_cover_above_windows_reduce_flashes_and_poison() {
    let scratch = psiv_testkit::scratch_dir("compose-flight-unlit");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    add_ship_menu(scratch.path(), false);
    add_launch_assets(scratch.path(), Vec::new());

    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();
    let mut caches = RenderCaches::load(&data, &overlay).unwrap();

    let mut session = session_on_town(data, BTreeMap::new());
    let battle_files = BattleFiles::load_overlay(&overlay).unwrap();
    session.enable_battles(&battle_files).unwrap();
    let mut state = PresentationState::default();
    assert!(state.configure_manifest(&overlay).is_empty());
    assert_observed(state.enter_field(&session));

    // Advance `$8011` until `flight_view` holds a live caption on an unlit pack
    // (`cram.live == false`) with no active cover.
    assert!(session.debug_start_event(0x8011));
    let mut pace = RetailPace::default();
    let mut reached_exposed_caption = false;
    for _ in 0..450 {
        let token = state.begin_tick(Some(session.activity()));
        let frame = pace.field_frame(&mut session);
        assert_observed(state.observe_frame(token, &session, frame, &overlay));
        if session
            .flight_view()
            .and_then(|v| v.caption.as_deref())
            .is_some()
            && state.display().transition().is_none()
        {
            reached_exposed_caption = true;
            break;
        }
    }
    assert!(
        reached_exposed_caption,
        "unlit sandbox must reach exposed captioned flight hold"
    );
    assert!(!session.runtime().cram().live);
    assert_eq!(state.flight_caption(), Some(SYNTH_CAPTION));

    // 1. Exposed unlit in-flight caption refuses strictly.
    assert_eq!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default()
        ),
        Err(Unsupported::Mode("flight"))
    );

    // 2. Opaque full-screen `CoverPlane::Scene` (age 0 of `SceneFadeIn`, level 7)
    //    completely hides `z <= 560` and composes solid black.
    observe_synthetic_events(
        &mut state,
        &session,
        &overlay,
        vec![RuntimeEvent::ScenePresentation {
            panel_dialogue_mode: false,
            op: SceneOp::FadeIn,
        }],
    );
    let opaque_scene_cover = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("opaque full-screen CoverPlane::Scene occludes in-flight");
    assert_solid_covered(&opaque_scene_cover, [0, 0, 0], "opaque SceneFadeIn");

    // Advancing one presentation tick drops `SceneFadeIn` to partial level 6:
    // unresolved lower planet planes now peek through -> must refuse!
    observe_synthetic_events(&mut state, &session, &overlay, Vec::new());
    assert_eq!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default()
        ),
        Err(Unsupported::Mode("flight"))
    );

    // 3. `FieldPoisonFlash` during in-flight refuses rather than filling red.
    observe_synthetic_events(
        &mut state,
        &session,
        &overlay,
        vec![RuntimeEvent::FieldPoisonFlash],
    );
    assert_eq!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default()
        ),
        Err(Unsupported::Overlay(
            "a flight screen during a poison flash"
        ))
    );

    // 4. Public `TextPlaneRenderer` API itself remains intact for Godot's
    //    `TextPlaneLayer` when explicitly invoked with a flight caption.
    let mut text_renderer = TextPlaneRenderer::default();
    text_renderer.configure(session.runtime().dialogue_pack().clone());
    let status = text_renderer
        .sync(
            state.text_plane(),
            Some(SYNTH_CAPTION),
            Some(state.cram()),
            &overlay,
        )
        .expect("TextPlaneRenderer still rasterizes flight captions directly");
    let PlaneStatus::Ready { surface, changed } = status else {
        panic!("expected non-empty flight caption surface");
    };
    assert!(changed);
    // Caption draws at y = 184..200; verify opaque pixels exist inside the
    // caption strip while rows outside it remain transparent.
    let caption_opaque = (184..200)
        .flat_map(|y| (32..WIDTH).map(move |x| (x, y)))
        .filter(|&(x, y)| surface.rgba()[(y * WIDTH + x) * 4 + 3] == 255)
        .count();
    assert!(
        caption_opaque > 0,
        "caption glyphs must paint opaque pixels"
    );
    assert_eq!(
        surface.rgba()[3],
        0,
        "pixel (0, 0) outside caption stays transparent"
    );

    // 5. `CoverPlane::AboveWindows` `Screen` (z = 1100) via real encounter
    //    entry while in-flight: opaque in Retail style composes full white;
    //    translucent in ReduceFlashes style refuses when unoccluded underneath.
    let ev = session.debug_encounter_entry(0x0000);
    assert_observed(state.observe_events(&session, &[ev]));
    let mut saw_bright_screen = false;
    for _ in 0..80 {
        assert_observed(state.step(&mut session, Pad::NEUTRAL, &overlay));
        if let Some(word) = session.runtime().battle_entry_screen() {
            assert!(
                session.flight_view().is_some(),
                "flight_view stays active during encounter entry screen"
            );
            let rgb = cram_rgb(word);
            let retail_screen = renderer
                .compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    RenderOptions {
                        style: PresentationStyle::Retail,
                        ..RenderOptions::default()
                    },
                )
                .expect("opaque Retail AboveWindows Screen occludes in-flight");
            assert_solid_covered(&retail_screen, rgb, "Retail AboveWindows Screen");

            let reduced_rgba =
                f32_rgba_to_u8(cram_transition_color(rgb, PresentationStyle::ReduceFlashes));
            if reduced_rgba[3] < 255 {
                saw_bright_screen = true;
                assert_eq!(
                    renderer.compose_frame(
                        &state,
                        &mut caches,
                        &session,
                        &overlay,
                        RenderOptions {
                            style: PresentationStyle::ReduceFlashes,
                            ..RenderOptions::default()
                        },
                    ),
                    Err(Unsupported::Mode("flight")),
                    "translucent ReduceFlashes Screen must not hide unresolved flight planes"
                );
                break;
            }
        }
    }
    assert!(
        saw_bright_screen,
        "encounter entry must produce a translucent ReduceFlashes Screen while in-flight"
    );
}
