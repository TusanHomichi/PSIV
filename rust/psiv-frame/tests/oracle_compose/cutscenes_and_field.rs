//! Whole-frame compose oracle checks for panel cutscenes (MeetingRika, Rykros),
//! the ending cutscene (`$8021`, including staff roll and scrolling credits),
//! and the 5 active field scene pairs (#886).

use psiv_core::StepFrames;
use psiv_data::{GameData, PRESENTATION_FILE, PackOverlay};
use psiv_frame::Rect;
use psiv_frame::scene::planes::stage_colour;
use psiv_frame::software::{RenderOptions, Renderer};
use psiv_runtime::{Pad, scene_fixture};

use crate::compose_verify::{
    ComposeHost, FULL, PairPin, VerifyReport, load_retail_pack, verify_pair,
};
use crate::{
    SceneRun, distinct_rgb_count, frame_is_solid, rect_has_non_color, run_scene_pairs,
    run_scene_pairs_with, white_rgb,
};

pub const RIKA_PAIRS: &[PairPin] = &[PairPin {
    name: "meeting-rika",
    tick: 195,
    frame: 7250,
    path: "build/certify/oracle/meeting-rika/frame_7250.png",
    sha: "d8fc26ae6987e416ee75c02cd10ea4975e9be22485b8feeda84161aa489888c9",
    rgb_sha: None,
    rect: FULL,
}];

pub const RYKROS_PAIRS: &[PairPin] = &[
    PairPin {
        name: "rykros-tone-before",
        tick: 929,
        frame: 8141,
        path: "build/certify/oracle/rykros-tone/frame_8141.png",
        sha: "42ec0fa013bd820be2e4c513d6132e994bd9b67945215d57df5416013e64557f",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "rykros-tone-rise",
        tick: 945,
        frame: 8157,
        path: "build/certify/oracle/rykros-tone/frame_8157.png",
        sha: "57b58484211d05edb01659c4b1ac37ecf0f26f4869ef3cd1952fb043036da7d4",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "rykros-tone-restore",
        tick: 970,
        frame: 8185,
        path: "build/certify/oracle/rykros-tone/frame_8185.png",
        sha: "8e741535209dcb16ad0c21d0df433366f5346b7a1e2cf518bba4f123b2a70a2d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "rykros-tone-after",
        tick: 989,
        frame: 8201,
        path: "build/certify/oracle/rykros-tone/frame_8201.png",
        sha: "42ec0fa013bd820be2e4c513d6132e994bd9b67945215d57df5416013e64557f",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "rykros-portrait",
        tick: 1004,
        frame: 8216,
        path: "build/certify/oracle/rykros-portrait/frame_8216.png",
        sha: "23d700fb35f7b30e03f6a4ebc256dbd3a4463f54bc51963cbfb8da90ce9497e3",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "rykros-palette-cycle",
        tick: 1327,
        frame: 8580,
        path: "build/certify/oracle/rykros-palette-cycle/frame_8580.png",
        sha: "ecd5f339178c350b6a9e00a041571e64d0a16e14abea57f68f152f6d92c9f056",
        rgb_sha: None,
        rect: FULL,
    },
];

pub const ENDING_PAIRS: &[PairPin] = &[
    PairPin {
        name: "ending-elsydeon",
        tick: 1744,
        frame: 8930,
        path: "build/certify/oracle/ending-elsydeon/frame_8930.png",
        sha: "8df256f388e10fedfd36aaf0a63108f5bebd33cf85759841e406adbe2df3d2fb",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "ending-elsydeon-tone",
        tick: 1780,
        frame: 8984,
        path: "build/certify/oracle/ending-elsydeon-tone/frame_8984.png",
        sha: "e64b98901e98adcc17acb624adb30b077f27c6305453936ffa9d51209ab38f90",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "ending-tone-loop-before",
        tick: 2657,
        frame: 9893,
        path: "build/certify/oracle/ending-tone-loop/frame_9893.png",
        sha: "b2512c571239ffe7bf6852952290103e9027d28970d77758b5cb2f02d18b5f05",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "ending-tone-loop-rise",
        tick: 2674,
        frame: 9910,
        path: "build/certify/oracle/ending-tone-loop/frame_9910.png",
        sha: "418a345a06ea86d18d4ffb8c8b0e8fc96937aaa40ba2b29122b2381b7d2c8621",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "ending-tone-loop-white",
        tick: 2714,
        frame: 9950,
        path: "build/certify/oracle/ending-tone-loop/frame_9950.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
];

pub const ANGER_PAIRS: &[PairPin] = &[PairPin {
    name: "anger-tower-barrier",
    tick: 108,
    frame: 7384,
    path: "build/certify/oracle/anger-tower-barrier/frame_7384.png",
    sha: "93f08b3d8a7078ff98a735ecf835fbded1d36c8ab6a38c4c54aa48038dd0dd59",
    rgb_sha: None,
    rect: FULL,
}];

// Rows 0..72 hold an unpinned wandering NPC on map $13 (certify,
// TAPE_42). The remaining rows include the full width in both hosts.
pub const RECOVERY_PAIRS: &[PairPin] = &[PairPin {
    name: "recovery-flash",
    tick: 78,
    frame: 7246,
    path: "build/certify/oracle/recovery-flash/frame_7246.png",
    sha: "8cbf9084e55223ef8be0f2887c8e5724efc006ba8aaef6291bf927d5e15a7621",
    rgb_sha: None,
    rect: Rect::new(0, 72, 320, 152),
}];

pub const ZIO_PAIRS: &[PairPin] = &[PairPin {
    name: "zio-barrier-ramp",
    tick: 290,
    frame: 7462,
    path: "build/certify/oracle/zio-barrier-ramp/frame_7462.png",
    sha: "61d204e36a877cb9508e5da5218e9f21292a2d1f6924a6749bee8e1c15869e3f",
    rgb_sha: None,
    rect: FULL,
}];

pub const TORCH_PAIRS: &[PairPin] = &[
    PairPin {
        name: "eclipse-torch-white",
        tick: 159,
        frame: 7355,
        path: "build/certify/oracle/eclipse-torch-white/frame_7355.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-white-2",
        tick: 200,
        frame: 7396,
        path: "build/certify/oracle/eclipse-torch-white/frame_7396.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
];

#[test]
fn meeting_rika_and_rykros_panel_cutscene_pairs_match_oracle() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "panel-cutscenes") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let mut report = VerifyReport::new("panel-cutscenes");
    report.merge(run_scene_pairs(
        "meeting-rika",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x8007,
            event_frame: 30,
            use_retail_pace: true,
            enable_battles: false,
        },
        RIKA_PAIRS,
    ));
    report.merge(run_scene_pairs(
        "rykros",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x801B,
            event_frame: 30,
            use_retail_pace: true,
            enable_battles: false,
        },
        RYKROS_PAIRS,
    ));
    report.finish(RIKA_PAIRS.len() + RYKROS_PAIRS.len());
}

#[test]
fn ending_elsydeon_tone_staff_and_credits_compose_through_presentation_state() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "ending") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let build = || {
        let session = scene_fixture(data.clone(), 0x8021, StepFrames::default())
            .expect("$8021 fixture exists")
            .expect("$8021 fixture builds");
        ComposeHost::new(session, &data, &overlay, false)
    };
    let mut host = build();
    let mut skip = build();

    let mut report = VerifyReport::new("ending");
    let mut rise_frame = None;
    // Only the primary host draws the intervening $666 step in each direction.
    let mut staff_fade = [0x888, 0x666, 0x222, 0x666, 0xaaa].into_iter().peekable();
    let mut glyphs = None;
    let mut first_credits: Option<(u16, psiv_frame::Frame)> = None;
    let mut drew_credits_between = false;
    let mut saw_credits_scroll = false;

    for step in 1..80_000u32 {
        let token = host.state.begin_tick(Some(host.session.activity()));
        let skip_token = skip.state.begin_tick(Some(skip.session.activity()));
        if step == 30 {
            assert!(host.session.debug_start_event(0x8021));
            let _ = host.state.start_debug_scene(&host.session, 0x8021);
            assert!(skip.session.debug_start_event(0x8021));
            let _ = skip.state.start_debug_scene(&skip.session, 0x8021);
        }
        let frame = host.session.frame(Pad::NEUTRAL);
        let skip_frame = skip.session.frame(Pad::NEUTRAL);
        let _ = host
            .state
            .observe_frame(token, &host.session, frame, &overlay);
        let _ = skip
            .state
            .observe_frame(skip_token, &skip.session, skip_frame, &overlay);
        let tick = step + 1;

        // Draw the preceding scene frame only on the primary host.
        if ENDING_PAIRS.iter().any(|pair| pair.tick == tick + 1) {
            host.compose_once(
                &renderer,
                &overlay,
                RenderOptions::default(),
                "ending lead-in",
            );
        }
        for pair in ENDING_PAIRS.iter().filter(|p| p.tick == tick) {
            let drawn = host.compose_shot(
                &mut skip,
                &renderer,
                &overlay,
                RenderOptions::default(),
                pair,
            );
            if pair.name == "ending-tone-loop-rise" {
                assert!(
                    rect_has_non_color(&drawn, FULL, white_rgb()),
                    "ending-tone-loop-rise must be non-white before saturation"
                );
                rise_frame = Some(drawn.clone());
            }
            if pair.name == "ending-tone-loop-white" {
                assert!(
                    host.state.cram().live(),
                    "ending white must come from live CRAM"
                );
                assert!(
                    host.state.cram().words().iter().all(|&w| w == 0x0EEE),
                    "ending white must saturate all 64 CRAM words to 0x0EEE"
                );
                assert!(
                    host.state.display().transition().is_none(),
                    "ending white must not come from a stuck transition cover"
                );
                assert!(frame_is_solid(&drawn, FULL, white_rgb()));
                assert_ne!(
                    rise_frame.as_ref().expect("captured tone rise"),
                    &drawn,
                    "ending tone loop must transition from non-white rise to white"
                );
            }
            report.record(pair, verify_pair(pair, &drawn));
        }

        // US loc_79C8E and loc_79CCA fade one palette word. All four RunText2
        // entries have transferred by the first non-white observation.
        // The same glyphs must darken, then brighten in the same positions.
        if host.state.text_plane().is_visible()
            && host.session.runtime().cram().display
            && host.state.cram().live()
            && staff_fade.peek() == Some(&host.state.cram().words()[psiv_runtime::TEXT_COLOUR_SLOT])
        {
            let word = staff_fade.next().unwrap();
            let staff = if word == 0x666 {
                host.compose_once(
                    &renderer,
                    &overlay,
                    RenderOptions::default(),
                    "ending-staff-between",
                )
            } else {
                host.compose_with_skip(
                    &mut skip,
                    &renderer,
                    &overlay,
                    RenderOptions::default(),
                    "ending-staff-fade",
                )
            };
            staff.covered(FULL).unwrap();
            let residency = host.caches.residency().text;
            assert!(residency.surface_bytes > 0 && residency.images > 0);
            let ink = psiv_data::color::cram_rgb(word);
            let background = stage_colour(Some(host.state.cram()));
            assert_ne!(ink, background);
            let mut mask = Vec::new();
            for row in [64, 88, 112, 136] {
                let start = mask.len();
                for y in row..row + 16 {
                    for x in 24..280 {
                        let pixel = staff.pixel(x, y).unwrap();
                        if pixel != background {
                            assert_eq!(pixel, ink, "ink at ({x}, {y}) during {word:03x}");
                            mask.push((x, y));
                        }
                    }
                }
                assert!(mask.len() > start, "empty staff entry at row {row}");
            }
            if let Some(first) = &glyphs {
                assert_eq!(&mask, first, "fade moved the staff glyphs");
            } else {
                glyphs = Some(mask);
            }
        }

        // Scrolling credits (`EndingCreditsView` via `CreditsCompositor`):
        // verify multi-colour output, residency, skipped-draw equivalence
        // and visible pixel motion as `fg_y_scroll` advances.
        let credits_scroll = host
            .session
            .runtime()
            .ending_credits()
            .map(|credits| credits.fg_y_scroll);
        if let Some(scroll_y) = credits_scroll
            && scroll_y > 0
            && host.session.runtime().cram().display
            && host.state.cram().live()
            && host.state.cram().words().iter().any(|&w| w != 0)
        {
            match &first_credits {
                None => {
                    let composed = host.compose_with_skip(
                        &mut skip,
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "ending-credits-scroll-1",
                    );
                    composed.covered(FULL).unwrap();
                    assert!(host.caches.residency().credits_active);
                    assert!(host.caches.residency().credits_bytes > 0);
                    assert!(
                        rect_has_non_color(&composed, FULL, [0, 0, 0]),
                        "ending credits must not be all-black"
                    );
                    assert!(
                        distinct_rgb_count(&composed, FULL, 3) >= 3,
                        "ending credits must render multi-colour art/glyphs"
                    );
                    first_credits = Some((scroll_y, composed));
                }
                Some((first_y, first_frame))
                    if !saw_credits_scroll && scroll_y >= first_y.saturating_add(8) =>
                {
                    assert!(
                        drew_credits_between,
                        "primary host must draw between credits samples"
                    );
                    let scrolled = host.compose_with_skip(
                        &mut skip,
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "ending-credits-scroll-2",
                    );
                    scrolled.covered(FULL).unwrap();
                    assert_ne!(
                        &scrolled, first_frame,
                        "scrolling ending credits must visibly advance pixels"
                    );
                    saw_credits_scroll = true;
                }
                Some((first_y, _)) if !drew_credits_between && scroll_y > *first_y => {
                    host.compose_once(
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "ending-credits-between",
                    );
                    drew_credits_between = true;
                }
                _ => {}
            }
        }

        if staff_fade.peek().is_none() && saw_credits_scroll {
            break;
        }
    }

    assert_eq!(staff_fade.next(), None, "unfinished staff fade");
    assert!(
        first_credits.is_some(),
        "reached EndingCreditsView scrolling credits"
    );
    assert!(
        saw_credits_scroll,
        "ending credits must visibly scroll across compose_frame calls"
    );
    host.assert_unobserved_refused(&renderer, &overlay, RenderOptions::default(), "ending");
    eprintln!(
        "ending staff roll & scrolling credits: verified glyph colours and positions, residency, scrolling and skipped draws"
    );
    report.finish(ENDING_PAIRS.len());
}

#[test]
fn active_field_scene_pairs_match_oracle() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "active-field-scenes") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let mut report = VerifyReport::new("active-field-scenes");
    report.merge(run_scene_pairs(
        "anger-tower-barrier",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x99,
            event_frame: 30,
            use_retail_pace: true,
            enable_battles: false,
        },
        ANGER_PAIRS,
    ));
    report.merge(run_scene_pairs(
        "recovery-flash",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x21,
            event_frame: 30,
            use_retail_pace: true,
            enable_battles: false,
        },
        RECOVERY_PAIRS,
    ));
    report.merge(run_scene_pairs(
        "zio-barrier-ramp",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x30,
            event_frame: 42,
            use_retail_pace: true,
            enable_battles: false,
        },
        ZIO_PAIRS,
    ));

    // Eclipse Torch (`$47`) produces two white flashes via live CRAM fills at
    // ticks 159 and 200. Verify pre-flash non-white controls at ticks 157 and
    // 199 (proving the restore between flashes) and that both white frames come
    // from live CRAM (`0x0EEE`), not a stuck transition cover.
    let mut saw_pre_157 = false;
    let mut saw_pre_199 = false;
    let mut saw_white_159 = false;
    let mut saw_white_200 = false;
    report.merge(run_scene_pairs_with(
        "eclipse-torch-white",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x47,
            event_frame: 35,
            use_retail_pace: true,
            enable_battles: false,
        },
        TORCH_PAIRS,
        |tick, host| match tick {
            157 | 199 => {
                let pre = host.compose_checked(
                    &renderer,
                    &overlay,
                    RenderOptions::default(),
                    "eclipse-torch-pre-flash",
                );
                assert!(
                    rect_has_non_color(&pre, FULL, white_rgb()),
                    "eclipse-torch tick {tick} before flash must be non-white"
                );
                assert!(
                    host.state.cram().words().iter().any(|&w| w != 0x0EEE),
                    "eclipse-torch tick {tick} CRAM must not be all-white before fill"
                );
                if tick == 157 {
                    saw_pre_157 = true;
                } else {
                    saw_pre_199 = true;
                }
            }
            159 | 200 => {
                assert!(
                    host.state.cram().live(),
                    "eclipse-torch tick {tick} white must come from live CRAM"
                );
                assert!(
                    host.state.cram().words().iter().all(|&w| w == 0x0EEE),
                    "eclipse-torch tick {tick} must fill all 64 CRAM words with 0x0EEE"
                );
                assert!(
                    host.state.display().transition().is_none(),
                    "eclipse-torch tick {tick} must not come from a stuck transition cover"
                );
                if tick == 159 {
                    saw_white_159 = true;
                } else {
                    saw_white_200 = true;
                }
            }
            _ => {}
        },
    ));
    assert!(saw_pre_157 && saw_pre_199 && saw_white_159 && saw_white_200);
    report.finish(ANGER_PAIRS.len() + RECOVERY_PAIRS.len() + ZIO_PAIRS.len() + TORCH_PAIRS.len());
}

/// `Cutscene_ProfoundDarkness` (`$8020`) on map `$108` (`TheEdge_Part9`, whose
/// active sprite plane is FG): `loc_55D78` rewrites `Camera_Y_Pos_FG` with
/// positive and negative wave displacements while `loc_78ECE` never rebuilds
/// the VDP sprite table. Strict whole-frame composition and live presentation
/// must keep all five party sprites stationary and never reject the split
/// FG/BG camera (#575).
#[test]
fn profound_darkness_flash_loop_keeps_party_sprites_stationary_across_wave_samples() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "profound-darkness-wave") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let initial = psiv_runtime::Session::start(data.clone())
        .field()
        .expect("pack boots");
    let mut game = psiv_core::GameState::from_snapshot(&initial.runtime().game().snapshot());
    game.set_party([
        Some(psiv_core::CharId(0)),
        Some(psiv_core::CharId(3)),
        Some(psiv_core::CharId(5)),
        Some(psiv_core::CharId(8)),
        Some(psiv_core::CharId(9)),
    ]);
    let save = psiv_core::RetailSave {
        snapshot: game.snapshot(),
        location: psiv_core::RetailLocation {
            world_index: 0,
            map_index_2: 0,
            map_index: 0x0108,
            char_x: 0x0100,
            char_y: 0x0160,
        },
    };
    let session = psiv_runtime::Session::start(data.clone())
        .with_step_frames(StepFrames::default())
        .from_save(save)
        .expect("map 0x108 save loads");
    assert_eq!(
        session.runtime().camera().active_plane(),
        psiv_core::CameraPlane::Foreground,
        "map $108 selects FG as its active sprite plane"
    );

    let mut host = ComposeHost::new(session, &data, &overlay, false);
    assert!(host.session.debug_start_event(0x8020));
    let _ = host.state.start_debug_scene(&host.session, 0x8020);

    // Record every `(x, y, rgb)` pixel inside `rect` that differs from the
    // pre-loop black backdrop (opaque non-black party sprite pixels on CRAM
    // line 2, which `loc_78ECE` never modifies, so they stay identical at the
    // exact same screen coordinates across quiet and flashing passes alike).
    let sprite_pixels = |frame: &psiv_frame::Frame,
                         rect: Rect,
                         backdrop: [u8; 3]|
     -> Vec<(usize, usize, [u8; 3])> {
        let mut pixels = Vec::new();
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                let pixel = frame.pixel(x as usize, y as usize).unwrap_or(backdrop);
                if pixel != backdrop {
                    pixels.push((x as usize, y as usize, pixel));
                }
            }
        }
        pixels
    };

    // Advance until right before `ProfoundDarknessFlashLoop` (after V-formation
    // placement, DMA, and fade-in finish) and capture the stationary baseline.
    let mut live_canvas = psiv_frame::field::FieldCanvas::new();
    let mut baseline_sprites = None;
    let mut baseline_pixels = None;
    for _ in 0..300 {
        let effects = host.step(Pad::NEUTRAL, &overlay);
        if host.session.runtime().map_updates().vertical_scroll {
            break;
        }
        let cram = host.session.runtime().cram();
        if host.state.picture().visible() == Some(0x001D_E03A)
            && cram.display
            && cram.words[32..48].iter().any(|&w| w & 0x0EEE != 0)
        {
            let composed = host.compose_checked(
                &renderer,
                &overlay,
                RenderOptions::default(),
                "profound-darkness-pre-loop",
            );
            let field = host
                .state
                .animated_field(&host.session)
                .expect("animated field available");
            let viewport = psiv_frame::field::FieldViewport::for_session(&host.session);
            live_canvas
                .render_presentation(&field, host.state.visuals(), &overlay, viewport)
                .expect("pre-loop live presentation renders");
            let sprites: Vec<_> = live_canvas
                .sprites()
                .iter()
                .map(|sprite| (sprite.object, sprite.rect))
                .collect();
            if sprites.len() == 5 {
                assert_eq!(
                    effects.camera_target,
                    psiv_frame::presenter::CameraTarget::Field(0, 0)
                );
                let backdrop = psiv_data::color::cram_rgb(host.session.runtime().cram().words[0]);
                let pixels: Vec<_> = sprites
                    .iter()
                    .map(|&(_, rect)| sprite_pixels(&composed, rect, backdrop))
                    .collect();
                baseline_sprites = Some(sprites);
                baseline_pixels = Some(pixels);
            }
        }
    }
    let baseline = baseline_sprites.expect("captured 5-party baseline before loc_78ECE");
    let baseline_pixels = baseline_pixels.expect("captured 5-party strict pixels");
    assert!(
        baseline_pixels.iter().all(|pixels| !pixels.is_empty()),
        "all five party sprites draw visible pixels on the final pre-loop frame"
    );
    assert!(
        host.session.runtime().map_updates().vertical_scroll,
        "entered loc_78ECE vertical scroll loop"
    );

    // Step across enough passes to cover both positive and negative `loc_55D78`
    // wave displacements (`fg_y > 0` and `fg_y < 0`), verifying strict
    // whole-frame rendering, live presentation canvas, and camera target keep
    // all five party sprites at their exact pre-loop screen coordinates.
    let mut saw_positive = false;
    let mut saw_negative = false;
    for pass in 0..200 {
        if pass > 0 {
            let effects = host.step(Pad::NEUTRAL, &overlay);
            assert_eq!(
                effects.camera_target,
                psiv_frame::presenter::CameraTarget::Field(0, 0),
                "pass {pass}: presenter camera target must stay at (0, 0)"
            );
        }
        let runtime = host.session.runtime();
        let updates = runtime.map_updates();
        assert!(
            updates.vertical_scroll,
            "pass {pass}: vertical scroll active"
        );
        let fg_y = runtime
            .camera()
            .position_on(psiv_core::CameraPlane::Foreground)
            .1;
        assert_eq!(
            fg_y,
            i32::from(updates.scroll_writes[0].word as i16),
            "pass {pass}: FG camera Y exposes loc_55D78 write"
        );
        assert_eq!(
            runtime.sprite_camera().position(),
            (0, 0),
            "pass {pass}: sprite camera stays frozen at (0, 0)"
        );
        if fg_y > 0 {
            saw_positive = true;
        } else if fg_y < 0 {
            saw_negative = true;
        }

        // Strict whole-frame compose must succeed even when FG != BG, and every
        // party sprite's non-black pixels must stay pinned at their exact
        // baseline screen coordinates and CRAM line-2 colours.
        let composed = host.compose_checked(
            &renderer,
            &overlay,
            RenderOptions::default(),
            "profound-darkness-loop-pass",
        );
        for (slot, expected_pixels) in baseline_pixels.iter().enumerate() {
            for &(x, y, expected_rgb) in expected_pixels {
                assert_eq!(
                    composed.pixel(x, y),
                    Some(expected_rgb),
                    "pass {pass} (fg_y={fg_y}): strict composed sprite slot {slot} shifted at ({x}, {y})"
                );
            }
        }

        // Live presentation canvas must also place the exact same stationary sprites.
        let field = host
            .state
            .animated_field(&host.session)
            .expect("animated field available");
        let viewport = psiv_frame::field::FieldViewport::for_session(&host.session);
        assert_eq!(viewport.origin(), (0, 0), "pass {pass}: viewport origin");
        live_canvas
            .render_presentation(&field, host.state.visuals(), &overlay, viewport)
            .unwrap_or_else(|err| panic!("pass {pass}: live presentation failed: {err}"));
        let live_sprites: Vec<_> = live_canvas
            .sprites()
            .iter()
            .map(|sprite| (sprite.object, sprite.rect))
            .collect();
        assert_eq!(
            live_sprites, baseline,
            "pass {pass} (fg_y={fg_y}): live party sprites moved"
        );

        if saw_positive && saw_negative {
            break;
        }
    }
    assert!(saw_positive, "observed positive loc_55D78 FG wave sample");
    assert!(saw_negative, "observed negative loc_55D78 FG wave sample");
}
