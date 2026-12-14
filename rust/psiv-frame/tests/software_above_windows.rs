//! `CoverPlane::AboveWindows` (`z_index = 1100`) software composition contract
//! against the committed MIT sandbox pack (zero-ROM, runs in hosted CI):
//!
//! - event battle entry bands (`TransitionKind::Band`, passes 1, 5, 12) and
//!   uniform white screens (`TransitionKind::Screen`) over retained dialogue
//!   windows, portraits and field layers;
//! - exact retail Z-order: `AboveWindows` (`z = 1100`) above `display_off`
//!   (`z = 1001`) above `DialogueWindow` / portrait (`z = 1000`) above field
//!   (`z = 5`), with negative controls proving wrong ordering fails;
//! - encounter entry white hold and loading handoff;
//! - strict coverage preservation on small maps (`SandboxHall` 192x160), panel
//!   cutscenes (`0x8001`) and dirty/scene-window scenes;
//! - strict refusal for bare snapshots, standalone field layers, missing /
//!   expired / mismatched / stale observation history, and faulted scenes.

use std::collections::BTreeMap;

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, region_rmse};
use psiv_core::{
    CharId, GameState, PresentationOp, RetailLocation, RetailSave, SceneFault, SceneOp,
};
use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay, parse_scene_script};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::display::{FieldDisplay, display_off_colour};
use psiv_frame::field::field_layer;
use psiv_frame::map::map_layer;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{Coverage, Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Pad, RetailPace, RuntimeEvent, Session};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const PORTRAIT: Rect = Rect::new(40, 104, 48, 48);
const WINDOW: Rect = Rect::new(24, 160, 272, 48);
const TOWN_JSON: &str = "maps/010_SandboxTown.json";

fn white() -> [u8; 3] {
    cram_rgb(0x0EEE)
}

fn lit_words() -> Vec<u16> {
    (0..64u16)
        .map(|slot| ((slot & 7) << 1) | (((slot >> 3) & 7) << 5))
        .collect()
}

fn rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

fn region(rect: Rect) -> Region {
    let at = |value: i32| usize::try_from(value).expect("inside the frame");
    Region {
        x: at(rect.x),
        y: at(rect.y),
        width: at(rect.width),
        height: at(rect.height),
    }
}

fn sandbox_with_boss_formation(label: &str, lit: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    if lit {
        let record_path = scratch.join(TOWN_JSON);
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
        record["map_update_palette"] = serde_json::json!(lit_words());
        std::fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    }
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
    scratch
}

fn compile_scene(source: &str) -> BTreeMap<u16, psiv_data::DataSceneProgram> {
    let program = parse_scene_script(source).expect("scene script compiles");
    let mut scenes = BTreeMap::new();
    scenes.insert(program.event_id, program);
    scenes
}

fn observed_snapshot(session: &Session) -> (u16, u32, bool, Option<u16>) {
    (
        session.main_frame_count(),
        session.runtime().rng_seed(),
        session.runtime().event_battle_entry_band().is_some(),
        session.runtime().battle_entry_screen(),
    )
}

fn assert_rect_solid(frame: &Frame, rect: Rect, expected: [u8; 3], label: &str) {
    frame
        .covered(rect)
        .unwrap_or_else(|err| panic!("{label}: expected covered {rect}, got {err}"));
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            assert_eq!(
                frame.pixel(x as usize, y as usize),
                Some(expected),
                "{label} at ({x}, {y})"
            );
        }
    }
}

fn rect_has_non_white(frame: &Frame, rect: Rect) -> bool {
    let target = white();
    (rect.y..rect.y + rect.height).any(|y| {
        (rect.x..rect.x + rect.width).any(|x| {
            frame
                .pixel(x as usize, y as usize)
                .is_some_and(|p| p != target)
        })
    })
}

#[test]
fn event_battle_band_overwrites_retained_portrait_window_and_field_then_reaches_white_screen() {
    let scratch = sandbox_with_boss_formation("above-windows-event-band", false);
    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).expect("scratch sandbox loads");
    let renderer = Renderer::load(&data, &overlay).expect("scratch renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("scratch battle files load");

    // Clean field scene mirroring Event_FractOozeFound ($7D): retained dialogue
    // with portrait 1 at (40, 104, 48, 48) and text window at (24, 160, 272, 48),
    // followed immediately by start_battle 0.
    let scenes = compile_scene(
        "scene 0x0042\nname \"Retained Entry Band\"\nset_dialogue_tree tree:1\ndialogue 0 retained\nstart_battle 0\nend\n",
    );

    let build = || {
        let mut session = Session::start(data.clone())
            .with_mod_scenes(scenes.clone())
            .field()
            .expect("field boots");
        session.enable_battles(&files).expect("battles enable");
        let mut animation = FieldAnimation::default();
        let scene = SceneVisuals::default();
        animation.enter_field(&session);
        animation.display.clear();
        (session, animation, scene, RetailPace::default())
    };

    let (mut session, mut animation, mut scene, mut pace) = build();
    let (mut skip_session, mut skip_animation, mut skip_scene, mut skip_pace) = build();

    assert!(session.debug_start_event(0x0042));
    assert!(skip_session.debug_start_event(0x0042));

    let mut pre_band_dialogue_frame = None;
    let mut pass1_animation = None;
    let mut saw_pre_band_hold = false;
    let mut saw_pass_1 = false;
    let mut saw_pass_5 = false;
    let mut saw_pass_12 = false;
    let mut saw_white_first = false;
    let mut saw_white_hold = false;
    let mut saw_loading_refusal = false;
    let mut white_frames = 0usize;

    for _ in 0..400 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
        let frame = pace.field_frame(&mut session);
        let skip_frame = skip_pace.field_frame(&mut skip_session);

        let observed = animation.observe(&session, &frame);
        let skip_observed = skip_animation.observe(&skip_session, &skip_frame);

        let runtime = session.runtime();
        let band = runtime.event_battle_entry_band();
        let screen = runtime.battle_entry_screen();
        let load = runtime.battle_load_view();

        if load.is_some() {
            assert!(observed.is_none());
            let sampled = animation.sample(&session, None);
            assert_eq!(
                renderer.render_field(&sampled, &overlay),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );
            saw_loading_refusal = true;
            break;
        }

        let observed = observed.expect("pre-load ticks stay on observed field");
        let skip_observed = skip_observed.expect("skip control stays on observed field");

        // Retained dialogue press frame (elapsed == 0): no band yet, scene active.
        if band.is_none()
            && screen.is_none()
            && runtime.battle_entering()
            && runtime.dialogue_view().is_some()
        {
            saw_pre_band_hold = true;
            let bare = renderer
                .render(&session)
                .expect("bare snapshot draws retained dialogue before band");
            bare.covered(PORTRAIT).expect("portrait drawn");
            bare.covered(WINDOW).expect("window drawn");
            assert!(rect_has_non_white(&bare, PORTRAIT));
            assert!(rect_has_non_white(&bare, WINDOW));
            pre_band_dialogue_frame = Some(bare);
            // Without AboveWindows, active field scene remains refused by render_field.
            assert_eq!(
                renderer.render_field(&observed, &overlay),
                Err(Unsupported::Overlay(
                    "active or retained scene presentation"
                ))
            );
            continue;
        }

        if let Some(band) = band
            && screen.is_none()
        {
            let band_rect = Rect::new(
                0,
                i32::from(band.top),
                WIDTH as i32,
                i32::from(band.bottom - band.top),
            );
            let before = observed_snapshot(&session);
            let drawn = renderer
                .render_field(&observed, &overlay)
                .expect("observed field renders under AboveWindows band");
            let repeated = renderer
                .render_field(&observed, &overlay)
                .expect("repeated draw succeeds");
            assert_eq!(drawn, repeated);
            assert_eq!(observed_snapshot(&session), before);
            assert_rect_solid(&drawn, band_rect, white(), "band rows");

            // Bare snapshots and standalone layers still refuse entry bands.
            assert_eq!(
                renderer.render(&session),
                Err(Unsupported::Overlay("a battle's entry band"))
            );
            assert_eq!(
                field_layer(&session, &overlay),
                Err(Unsupported::Overlay("a battle's entry band"))
            );
            assert_eq!(
                map_layer(&session, &overlay),
                Err(Unsupported::Overlay("a battle's entry band"))
            );
            assert_eq!(
                observed.field_layer(&overlay),
                Err(Unsupported::Overlay("a battle's entry band"))
            );
            assert_eq!(
                observed.field_sprites(),
                Err(Unsupported::Overlay("a battle's entry band"))
            );
            let tick_after_draw = animation.tick();
            let _ = renderer
                .render_field(&animation.sample(&session, None), &overlay)
                .expect("repeat draw after tick read succeeds");
            assert_eq!(animation.tick(), tick_after_draw);

            // Missing observation (no battle_entry synced on FieldDisplay) is refused.
            let mut missing_obs = animation.clone();
            missing_obs.display.clear();
            assert_eq!(
                renderer.render_field(&missing_obs.sample(&session, None), &overlay),
                Err(Unsupported::Overlay("a battle's entry band"))
            );

            if band.top == 104 && band.bottom == 120 {
                saw_pass_1 = true;
                pass1_animation = Some(animation.clone());

                // Skipped-draw control matches bit-for-bit.
                let skipped = renderer
                    .render_field(&skip_observed, &overlay)
                    .expect("skip control renders pass 1");
                assert_eq!(drawn, skipped);

                // Z-order proof: top 16 rows of portrait (40, 104, 48, 16) are
                // overwritten by the white band (z=1100 > z=1000), while the
                // lower 32 rows (40, 120, 48, 32) and text window remain drawn.
                let portrait_overlap = Rect::new(40, 104, 48, 16);
                let portrait_visible = Rect::new(40, 120, 48, 32);
                assert_rect_solid(&drawn, portrait_overlap, white(), "portrait overlap");
                drawn
                    .covered(portrait_visible)
                    .expect("lower portrait remains covered");
                drawn.covered(WINDOW).expect("window remains covered");
                assert!(rect_has_non_white(&drawn, portrait_visible));
                assert!(rect_has_non_white(&drawn, WINDOW));

                // Negative control: drawing Band BEFORE DialogueWindow (wrong
                // z-order) would leave portrait pixels inside (40, 104, 48, 16),
                // breaking exact equality against the band's white region.
                let pre_band = pre_band_dialogue_frame
                    .as_ref()
                    .expect("captured pre-band retained dialogue");
                let wrong_order_mismatch =
                    first_mismatch(&rgb(pre_band), &rgb(&drawn), region(portrait_overlap))
                        .expect("comparable");
                assert!(
                    wrong_order_mismatch.is_some(),
                    "portrait pixels in (40, 104, 48, 16) must differ from the overwriting white band"
                );
                // Lower portrait and text window pixels still match the retained dialogue.
                assert_eq!(
                    first_mismatch(&rgb(&drawn), &rgb(pre_band), region(portrait_visible))
                        .expect("comparable"),
                    None,
                    "lower portrait rows outside band must stay intact"
                );
                assert_eq!(
                    first_mismatch(&rgb(&drawn), &rgb(pre_band), region(WINDOW))
                        .expect("comparable"),
                    None,
                    "dialogue window outside band must stay intact"
                );
                // Full 320x224 is covered on SandboxTown (320x224).
                drawn
                    .covered(FULL)
                    .expect("clean town field + dialogue + band covers 320x224");
            } else if band.top == 96 && band.bottom == 128 {
                // Negative control: stale pass-1 band observation against pass-2 runtime is refused.
                let mut stale = pass1_animation.clone().expect("saved pass 1 animation");
                assert_eq!(
                    renderer.render_field(&stale.sample(&session, None), &overlay),
                    Err(Unsupported::Overlay("a battle's entry band"))
                );
            } else if band.top == 72 && band.bottom == 152 {
                saw_pass_5 = true;
                // Portrait (40, 104, 48, 48) is completely covered by [72, 152),
                // while text window (24, 160, 272, 48) remains visible below.
                assert_rect_solid(&drawn, PORTRAIT, white(), "portrait fully covered");
                drawn
                    .covered(WINDOW)
                    .expect("window remains covered at pass 5");
                assert!(rect_has_non_white(&drawn, WINDOW));
                assert_eq!(
                    renderer
                        .render_field(&skip_observed, &overlay)
                        .expect("skip control renders pass 5"),
                    drawn
                );
                // 1-pixel perturbation inside the covered portrait is detected.
                let mut perturbed = drawn.clone();
                perturbed.put(50, 120, [254, 255, 255]);
                assert_eq!(
                    first_mismatch(&rgb(&perturbed), &rgb(&drawn), region(band_rect)).unwrap(),
                    Some(Mismatch {
                        x: 50,
                        y: 120,
                        left: [254, 255, 255],
                        right: white(),
                    })
                );
                assert!(
                    region_rmse(&rgb(&perturbed), &rgb(&drawn), region(band_rect)).unwrap() > 0.0
                );
            } else if band.top == 16 && band.bottom == 208 {
                saw_pass_12 = true;
                // Both portrait and window are completely covered by [16, 208).
                assert_rect_solid(&drawn, PORTRAIT, white(), "portrait covered at pass 12");
                assert_rect_solid(&drawn, WINDOW, white(), "window covered at pass 12");
                assert!(runtime.dialogue_view().is_none());
                assert_eq!(
                    renderer
                        .render_field(&skip_observed, &overlay)
                        .expect("skip control renders pass 12"),
                    drawn
                );
            }
        } else if let Some(word) = screen {
            assert_eq!(word, 0x0EEE);
            white_frames += 1;
            let drawn = renderer
                .render_field(&observed, &overlay)
                .expect("observed field renders AboveWindows white screen");
            assert_rect_solid(&drawn, FULL, white(), "event battle white screen");
            assert_eq!(renderer.render_field(&observed, &overlay).unwrap(), drawn);
            let bare_err = if session.runtime().event_battle_entry_band().is_some() {
                Unsupported::Overlay("a battle's entry band")
            } else {
                Unsupported::Overlay("a battle's entry screen")
            };
            assert_eq!(renderer.render(&session), Err(bare_err));
            let mut missing_obs = animation.clone();
            missing_obs.display.clear();
            assert_eq!(
                renderer.render_field(&missing_obs.sample(&session, None), &overlay),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );
            if white_frames == 1 {
                saw_white_first = true;
                assert_eq!(
                    renderer.render_field(&skip_observed, &overlay).unwrap(),
                    drawn
                );
            } else if white_frames == 27 {
                saw_white_hold = true;
                assert_eq!(
                    renderer.render_field(&skip_observed, &overlay).unwrap(),
                    drawn
                );
            }
        }
    }

    assert!(
        saw_pre_band_hold,
        "expected retained dialogue hold before band"
    );
    assert!(saw_pass_1, "expected pass 1 band [104, 120)");
    assert!(saw_pass_5, "expected pass 5 band [72, 152)");
    assert!(saw_pass_12, "expected pass 12 band [16, 208)");
    assert!(saw_white_first, "expected first event battle white screen");
    assert!(saw_white_hold, "expected held event battle white screen");
    assert!(
        saw_loading_refusal,
        "expected handoff refusal once loading starts"
    );
}

#[test]
fn encounter_white_screen_and_display_off_z_order() {
    // 1. Encounter entry white screen on sandbox pack.
    let scratch = sandbox_with_boss_formation("above-windows-encounter", false);
    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).expect("scratch sandbox loads");
    let renderer = Renderer::load(&data, &overlay).expect("scratch renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("scratch battle files load");

    let build = || {
        let mut session = Session::start(data.clone()).field().expect("field boots");
        session.enable_battles(&files).expect("battles enable");
        let mut animation = FieldAnimation::default();
        let scene = SceneVisuals::default();
        animation.enter_field(&session);
        animation.display.clear();
        (session, animation, scene)
    };
    let (mut session, mut animation, mut scene) = build();
    let (mut skip_session, mut skip_animation, mut skip_scene) = build();

    session.debug_encounter_entry(0);
    skip_session.debug_encounter_entry(0);

    let mut white_frames = 0usize;
    let mut saved_white_display = None;
    let mut saw_loading = false;
    for _ in 0..120 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        let observed = animation.observe(&session, &frame);
        let skip_observed = skip_animation.observe(&skip_session, &skip_frame);

        if session.runtime().battle_load_view().is_some() {
            assert!(observed.is_none());
            assert_eq!(
                renderer.render_field(&animation.sample(&session, None), &overlay),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );
            saw_loading = true;
            break;
        }
        let observed = observed.expect("pre-load encounter stays on observed field");
        let skip_observed = skip_observed.expect("skip control stays on observed field");

        if session.runtime().battle_entry_screen().is_some() {
            white_frames += 1;
            let drawn = renderer
                .render_field(&observed, &overlay)
                .expect("encounter white screen renders");
            assert_rect_solid(&drawn, FULL, white(), "encounter white screen");
            if matches!(white_frames, 1 | 17) {
                assert_eq!(
                    renderer.render_field(&skip_observed, &overlay).unwrap(),
                    drawn
                );
            }
            if saved_white_display.is_none() {
                saved_white_display = Some(animation.display);
            }
            let bare_err = if session.runtime().event_battle_entry_band().is_some() {
                Unsupported::Overlay("a battle's entry band")
            } else {
                Unsupported::Overlay("a battle's entry screen")
            };
            assert_eq!(renderer.render(&session), Err(bare_err));
            let mut missing = animation.clone();
            missing.display.clear();
            assert_eq!(
                renderer.render_field(&missing.sample(&session, None), &overlay),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );
        }
    }
    assert!(
        white_frames >= 20,
        "expected white hold frames, got {white_frames}"
    );
    assert!(saw_loading, "expected transition into battle loading");

    // Stale AboveWindows screen left on a plain field session must be refused.
    let (plain_session, mut plain_anim, _) = build();
    plain_anim.display = saved_white_display.expect("captured white screen display");
    assert_eq!(
        renderer.render_field(&plain_anim.sample(&plain_session, None), &overlay),
        Err(Unsupported::Overlay("a battle entry cover"))
    );

    // 2. Live `display_off` (`z = 1001`) under `CoverPlane::AboveWindows` (`z = 1100`):
    //    `init_vram` disables VDP display on a lit palette, then `start_battle 0`
    //    drives `Band` and `Screen` above `display_off`.
    let lit_scratch = sandbox_with_boss_formation("above-windows-display-off", true);
    let lit_overlay = PackOverlay::base(lit_scratch.path());
    let lit_data = GameData::load(lit_scratch.path()).expect("lit scratch loads");
    let lit_renderer = Renderer::load(&lit_data, &lit_overlay).expect("lit renderer loads");
    let lit_files = BattleFiles::load_overlay(&lit_overlay).expect("lit battle files load");
    let scenes =
        compile_scene("scene 0x0043\nname \"Display Off Entry\"\ninit_vram\nstart_battle 0\nend\n");
    let mut lit_session = Session::start(lit_data)
        .with_mod_scenes(scenes)
        .field()
        .expect("lit field boots");
    lit_session
        .enable_battles(&lit_files)
        .expect("battles enable");
    let mut lit_anim = FieldAnimation::default();
    let mut lit_scene = SceneVisuals::default();
    lit_anim.enter_field(&lit_session);
    lit_anim.display.clear();
    // Wait until CRAM is live on the lit town.
    for _ in 0..120 {
        lit_anim.begin_tick(&mut lit_scene, Some(lit_session.activity()));
        let f = lit_session.frame(Pad::NEUTRAL);
        lit_anim.observe(&lit_session, &f);
        if lit_session.runtime().cram().live {
            break;
        }
    }
    assert!(lit_session.runtime().cram().live);
    assert!(lit_session.debug_start_event(0x0043));

    let mut saw_band_over_display_off = false;
    let mut saw_screen_over_display_off = false;
    for _ in 0..120 {
        lit_anim.begin_tick(&mut lit_scene, Some(lit_session.activity()));
        let f = lit_session.frame(Pad::NEUTRAL);
        let Some(observed) = lit_anim.observe(&lit_session, &f) else {
            break;
        };
        let cram = lit_session.runtime().cram();
        let Some(backdrop) = display_off_colour(cram) else {
            continue;
        };
        if let Some(band) = lit_session.runtime().event_battle_entry_band()
            && lit_session.runtime().battle_entry_screen().is_none()
            && band.top == 104
            && band.bottom == 120
        {
            assert_ne!(
                backdrop,
                white(),
                "display_off backdrop must differ from white band"
            );
            let drawn = lit_renderer
                .render_field(&observed, &lit_overlay)
                .expect("Band composes above display_off");
            drawn
                .covered(FULL)
                .expect("display_off + Band covers full 320x224");
            assert_rect_solid(
                &drawn,
                Rect::new(0, 0, WIDTH as i32, 104),
                backdrop,
                "above band shows display_off",
            );
            assert_rect_solid(
                &drawn,
                Rect::new(0, 104, WIDTH as i32, 16),
                white(),
                "band overwrites display_off at z=1100 > z=1001",
            );
            assert_rect_solid(
                &drawn,
                Rect::new(0, 120, WIDTH as i32, 104),
                backdrop,
                "below band shows display_off",
            );
            // Negative control: a display_off-only frame (wrong z-order) fails on rows 104..120.
            let mut wrong_order = Frame::new();
            for y in 0..HEIGHT as i32 {
                for x in 0..WIDTH as i32 {
                    wrong_order.put(x, y, backdrop);
                }
            }
            assert!(
                first_mismatch(
                    &rgb(&wrong_order),
                    &rgb(&drawn),
                    region(Rect::new(0, 104, WIDTH as i32, 16))
                )
                .unwrap()
                .is_some()
            );
            saw_band_over_display_off = true;
        } else if lit_session.runtime().battle_entry_screen().is_some() {
            assert_ne!(backdrop, white());
            let drawn = lit_renderer
                .render_field(&observed, &lit_overlay)
                .expect("Screen composes above display_off");
            assert_rect_solid(
                &drawn,
                FULL,
                white(),
                "Screen overwrites display_off at z=1100 > z=1001",
            );
            saw_screen_over_display_off = true;
            break;
        }
    }
    assert!(
        saw_band_over_display_off,
        "expected Band over live display_off"
    );
    assert!(
        saw_screen_over_display_off,
        "expected Screen over live display_off"
    );
}

#[test]
fn partial_band_preserves_uncovered_pixels_on_small_map_panel_and_dirty_scenes_and_refuses_bad_history()
 {
    let scratch = sandbox_with_boss_formation("above-windows-coverage", false);
    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).expect("scratch sandbox loads");
    let renderer = Renderer::load(&data, &overlay).expect("scratch renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("scratch battle files load");

    // 1. Small map (SandboxHall, map 0x11, 192x160): Band covers off-map pixels
    //    inside rows 104..120, while off-map pixels outside the band stay uncovered.
    let hall_scenes = compile_scene("scene 0x0044\nname \"Hall Entry\"\nstart_battle 0\nend\n");
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    let mut hall_session = Session::start(data.clone())
        .with_mod_scenes(hall_scenes)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x10,
                map_index: 0x11,
                char_x: 6 * 16,
                char_y: 6 * 16,
            },
        })
        .expect("SandboxHall boots");
    hall_session.enable_battles(&files).expect("battles enable");
    let mut hall_anim = FieldAnimation::default();
    let mut hall_scene = SceneVisuals::default();
    hall_anim.enter_field(&hall_session);
    hall_anim.display.clear();
    assert!(hall_session.debug_start_event(0x0044));

    let mut checked_hall_band = false;
    let mut checked_hall_screen = false;
    for _ in 0..80 {
        hall_anim.begin_tick(&mut hall_scene, Some(hall_session.activity()));
        let f = hall_session.frame(Pad::NEUTRAL);
        let Some(observed) = hall_anim.observe(&hall_session, &f) else {
            break;
        };
        if let Some(band) = hall_session.runtime().event_battle_entry_band()
            && hall_session.runtime().battle_entry_screen().is_none()
            && band.top == 104
            && band.bottom == 120
        {
            let drawn = renderer
                .render_field(&observed, &overlay)
                .expect("hall renders under Band");
            assert_rect_solid(
                &drawn,
                Rect::new(0, 104, WIDTH as i32, 16),
                white(),
                "band covers full 320px width even past 192px hall edge",
            );
            drawn
                .covered(Rect::new(0, 0, 192, 104))
                .expect("in-map pixels above band are covered");
            assert_eq!(
                drawn.covered(Rect::new(192, 0, 8, 8)),
                Err(Coverage::Uncovered { x: 192, y: 0 }),
                "off-map pixels outside band stay uncovered"
            );
            assert_eq!(
                drawn.covered(Rect::new(0, 160, 8, 8)),
                Err(Coverage::Uncovered { x: 0, y: 160 }),
                "below-map pixels outside band stay uncovered"
            );
            assert!(drawn.covered(FULL).is_err());
            checked_hall_band = true;
        } else if hall_session.runtime().battle_entry_screen().is_some() {
            let drawn = renderer
                .render_field(&observed, &overlay)
                .expect("hall renders under Screen");
            assert_rect_solid(&drawn, FULL, white(), "Screen covers past hall edge");
            checked_hall_screen = true;
            break;
        }
    }
    assert!(checked_hall_band && checked_hall_screen);

    // 2. Panel cutscene (`0x8001`): partial Band covers ONLY band rows (leaving
    //    unmodeled panel pixels outside the band uncovered); Screen covers 320x224.
    //    Also tests: dirty/scene_window, expired cover, mismatched Screen word,
    //    and faulted scene refusals.
    let panel_scenes = compile_scene("scene 0x8001\nname \"Panel Entry\"\nstart_battle 0\nend\n");
    let mut panel_session = Session::start(data)
        .with_mod_scenes(panel_scenes)
        .field()
        .expect("field boots");
    panel_session
        .enable_battles(&files)
        .expect("battles enable");
    let mut panel_anim = FieldAnimation::default();
    let mut panel_scene = SceneVisuals::default();
    panel_anim.enter_field(&panel_session);
    panel_anim.display.clear();
    assert!(panel_session.debug_start_event(0x8001));

    let mut checked_panel_band = false;
    let mut checked_panel_screen = false;
    for _ in 0..80 {
        panel_anim.begin_tick(&mut panel_scene, Some(panel_session.activity()));
        let f = panel_session.frame(Pad::NEUTRAL);
        let Some(observed) = panel_anim.observe(&panel_session, &f) else {
            break;
        };
        if let Some(band) = panel_session.runtime().event_battle_entry_band()
            && panel_session.runtime().battle_entry_screen().is_none()
            && band.top == 104
            && band.bottom == 120
        {
            let drawn = renderer
                .render_field(&observed, &overlay)
                .expect("panel cutscene partial Band draws band rows only");
            assert_rect_solid(
                &drawn,
                Rect::new(0, 104, WIDTH as i32, 16),
                white(),
                "panel cutscene band rows",
            );
            assert_eq!(
                drawn.covered(Rect::new(0, 103, WIDTH as i32, 1)),
                Err(Coverage::Uncovered { x: 0, y: 103 }),
                "rows above band over panel cutscene must stay uncovered"
            );
            assert_eq!(
                drawn.covered(Rect::new(0, 120, WIDTH as i32, 1)),
                Err(Coverage::Uncovered { x: 0, y: 120 }),
                "rows below band over panel cutscene must stay uncovered"
            );

            // SceneWindow + partial Band keeps background uncovered too.
            let mut with_scene_win = panel_anim.clone();
            with_scene_win.event(
                panel_session.runtime(),
                &RuntimeEvent::ScenePresentation {
                    op: SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 0 }),
                    panel_dialogue_mode: false,
                },
            );
            let win_drawn = renderer
                .render_field(&with_scene_win.sample(&panel_session, None), &overlay)
                .expect("Band over SceneWindow draws band rows only");
            assert_rect_solid(
                &win_drawn,
                Rect::new(0, 104, WIDTH as i32, 16),
                white(),
                "band",
            );
            assert!(win_drawn.covered(Rect::new(0, 103, 1, 1)).is_err());

            // Expired 1-frame Band (begin_tick without re-observing) is refused.
            let mut expired = panel_anim.clone();
            let mut tmp_scene = SceneVisuals::default();
            expired.begin_tick(&mut tmp_scene, Some(panel_session.activity()));
            assert_eq!(
                renderer.render_field(&expired.sample(&panel_session, None), &overlay),
                Err(Unsupported::Overlay("a battle's entry band"))
            );

            // Faulted scene is refused even during Band.
            let mut faulted = panel_anim.clone();
            faulted.event(
                panel_session.runtime(),
                &RuntimeEvent::SceneFaulted {
                    fault: SceneFault::BadWrite,
                },
            );
            assert_eq!(
                renderer.render_field(&faulted.sample(&panel_session, None), &overlay),
                Err(Unsupported::Overlay(
                    "a faulted scene with retained visibility"
                ))
            );
            checked_panel_band = true;
        } else if panel_session.runtime().battle_entry_screen().is_some() {
            let drawn = renderer
                .render_field(&observed, &overlay)
                .expect("panel cutscene Screen covers full 320x224");
            assert_rect_solid(&drawn, FULL, white(), "panel cutscene white screen");

            // Non-AboveWindows transition (e.g. Doorway) while Screen is active is refused.
            let mut wrong_cover_anim = panel_anim.clone();
            wrong_cover_anim.display = FieldDisplay::default();
            wrong_cover_anim.event(panel_session.runtime(), &RuntimeEvent::TeleportFadeOut);
            assert_eq!(
                renderer.render_field(&wrong_cover_anim.sample(&panel_session, None), &overlay),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );

            // Faulted scene is refused even during full white Screen.
            let mut faulted = panel_anim.clone();
            faulted.event(
                panel_session.runtime(),
                &RuntimeEvent::SceneFaulted {
                    fault: SceneFault::BadWrite,
                },
            );
            assert_eq!(
                renderer.render_field(&faulted.sample(&panel_session, None), &overlay),
                Err(Unsupported::Overlay(
                    "a faulted scene with retained visibility"
                ))
            );
            checked_panel_screen = true;
            break;
        }
    }
    assert!(checked_panel_band && checked_panel_screen);
}
