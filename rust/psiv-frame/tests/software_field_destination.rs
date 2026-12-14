//! Observed field + ship destination screen (`Cutscene_InsideSpaceship`,
//! `$800D`) and post-`FieldReload` landing place-name window
//! (`PlaceNameWindow`) composition tests on the committed MIT sandbox pack
//! (zero-ROM, runs in hosted CI):
//!
//! - opening column growth, cursor wrapping across worlds, red cursor blink,
//!   planetary marker highlight blink, confirmation typing, closing stamp,
//!   live CRAM fading backdrop, cancel teardown, repeated/skipped draw
//!   controls, bare snapshot refusals, missing ship-menu / window refusals,
//!   poison-flash refusal, and negative pixel perturbations;
//! - post-`FieldReload` landing place-name window over the reloaded field with
//!   transparent gaps preserved, while non-destination panel cutscenes and
//!   unobserved mid-scene arrival are strictly refused.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch};
use psiv_core::{CharId, Flag, GameState, RetailLocation, RetailSave};
use psiv_data::color::cram_rgb;
use psiv_data::{DataSceneProgram, GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::field_layer;
use psiv_frame::map::map_layer;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Activity, Button, DestinationPhase, Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const PROMPT_RECT: Rect = Rect::new(8, 8, 128, 48);
const LIST_RECT: Rect = Rect::new(160, 48, 80, 72);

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

fn step_observed(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    pad: Pad,
) {
    animation.begin_tick(scene, Some(session.activity()));
    let frame = session.frame(pad);
    animation
        .observe(session, &frame)
        .expect("observed field stays active");
}

fn press_observed(
    session: &mut Session,
    animation: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    button: Button,
) {
    step_observed(session, animation, scene, Pad::new(button));
    step_observed(session, animation, scene, Pad::NEUTRAL);
}

fn add_ship_menu(pack: &Path, omit_list_window: bool) {
    let manifest_path = pack.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    let backgrounds: Vec<Value> = (0..8usize)
        .map(|covers| json!({"covers": covers, "file": format!("ship_{covers}.idx")}))
        .collect();
    let palette: Vec<Value> = (0..32u16)
        .map(|slot| {
            let word = (((slot & 7) << 1) | (((slot >> 3) & 3) << 5) | 0x0200).min(0x0EEE);
            json!({"rgb": cram_rgb(word)})
        })
        .collect();
    let mut windows = vec![
        json!({"id": 5, "x": 1, "y": 1, "width": 16, "height": 6}),
        json!({"id": 6, "x": 20, "y": 6, "width": 10, "height": 3}),
        json!({"id": 7, "x": 20, "y": 6, "width": 10, "height": 5}),
        json!({"id": 8, "x": 20, "y": 6, "width": 10, "height": 7}),
    ];
    if !omit_list_window {
        windows.push(json!({"id": 9, "x": 20, "y": 6, "width": 10, "height": 9}));
    }
    let record = json!({
        "kind": "ship_menu",
        "format_version": 1,
        "rom_sha256": manifest["rom"]["sha256"],
        "palette": palette,
        "colors": {"dark": [0, 0, 0], "highlight": [252, 252, 252]},
        "windows": windows,
        "place_windows": (0..9).map(|id| json!({
            "id": id,
            "x": 3,
            "y": 12,
            "width": 6 + id,
            "height": 3
        })).collect::<Vec<_>>(),
        "prompt": "WHERE TO?",
        "confirm_suffix": [" WILL BE", "THE TARGET."],
        "names": ["MOTAVIA", "DEZOLIS", "RYKROS", "ZELAN", "KURAN", "CASTLE"],
        "backgrounds": backgrounds
    });
    let bytes = serde_json::to_vec(&record).unwrap();
    manifest["ship_menu"] = json!({
        "path": "ship_menu.json",
        "sha256": kit_oracle::sha256(&bytes)
    });
    fs::write(pack.join("ship_menu.json"), bytes).unwrap();
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    for covers in 0..8u8 {
        let mut pixels = vec![1 + covers; WIDTH * HEIGHT];
        // Pixel (0, 0) uses slot 0; (1, 0) uses slot 14 (Rykros dark);
        // (2, 0) uses slot 8 (HIGHLIGHT_BASE_WORD 7 + world 1 Dezolis highlight);
        // (3, 0) uses slot 9 (world 2 Rykros highlight).
        pixels[0] = 0;
        pixels[1] = 14;
        pixels[2] = 8;
        pixels[3] = 9;
        fs::write(pack.join(format!("ship_{covers}.idx")), pixels).unwrap();
    }
}

fn add_arrival_travel_data(pack: &Path) {
    let manifest_path = pack.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    fs::create_dir_all(pack.join("travel")).unwrap();
    let travel = json!({
        "format_version": 2,
        "kind": "field_travel",
        "rom_sha256": manifest["rom"]["sha256"],
        "towns": [],
        "dungeons": [],
        "entries": [
            {
                "map": 0x10,
                "previous_map": 0x11,
                "name": "SANDBOX",
                "selector": 0xFE
            }
        ],
        "messages": {
            "towns_label": "TOWNS",
            "teleported": "Warped.",
            "cannot_be_used": "Cannot use here.",
            "not_enough_tp": "No TP."
        },
        "world_maps": []
    });
    let bytes = serde_json::to_vec(&travel).unwrap();
    manifest["travel"] = json!({
        "path": "travel/travel.json",
        "sha256": kit_oracle::sha256(&bytes)
    });
    fs::write(pack.join("travel/travel.json"), bytes).unwrap();
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn destination_session(pack: &Path, rykros_known: bool) -> Session {
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    // Flag 0xC6 selects mask 0xF8 -> rows [1, 2, 3, 4] from world 0 (Motavia).
    game.set(Flag::event(0xC6)).unwrap();
    if rykros_known {
        game.set(Flag::event(0xD0)).unwrap();
    }
    Session::start(GameData::load(pack).unwrap())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x10,
                map_index: 0x10,
                char_x: 12 * 16,
                char_y: 8 * 16,
            },
        })
        .unwrap()
}

fn enter_destination(
    session: &mut Session,
    anim: &mut FieldAnimation,
    scene: &mut SceneVisuals,
) -> Vec<(u8, u8)> {
    assert!(session.debug_start_event(0x800D));
    let mut opening_widths = Vec::new();
    for _ in 0..80 {
        step_observed(session, anim, scene, Pad::NEUTRAL);
        if let Some(view) = session.destination_view() {
            if view.phase == DestinationPhase::Opening {
                let pair = (view.prompt_columns, view.list_columns);
                if opening_widths.last().copied() != Some(pair) {
                    opening_widths.push(pair);
                }
            } else if view.phase == DestinationPhase::Choosing {
                return opening_widths;
            }
        }
    }
    panic!("destination menu never reached Choosing");
}

#[test]
fn observed_field_composes_destination_lifecycle_movement_fading_and_controls() {
    let scratch = psiv_testkit::scratch_dir("field-destination-lifecycle");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    add_ship_menu(scratch.path(), false);
    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();

    let mut session = destination_session(scratch.path(), true);
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    anim.enter_field(&session);
    for _ in 0..20 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }

    let mut twin = destination_session(scratch.path(), true);
    let mut twin_anim = FieldAnimation::default();
    let mut twin_scene = SceneVisuals::default();
    twin_anim.enter_field(&twin);
    for _ in 0..20 {
        step_observed(&mut twin, &mut twin_anim, &mut twin_scene, Pad::NEUTRAL);
    }

    assert!(session.debug_start_event(0x800D));
    let mut opening_widths = Vec::new();
    for _ in 0..80 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
        if let Some(view) = session.destination_view() {
            let rendered = renderer
                .render_field(&anim.sample(&session, None), &pack)
                .expect("destination renders across opening");
            rendered.covered(FULL).unwrap();
            if view.phase == DestinationPhase::Opening {
                let pair = (view.prompt_columns, view.list_columns);
                if opening_widths.last().copied() != Some(pair) {
                    opening_widths.push(pair);
                }
            } else if view.phase == DestinationPhase::Choosing {
                break;
            }
        }
    }
    let _ = enter_destination(&mut twin, &mut twin_anim, &mut twin_scene);
    assert!(
        opening_widths.len() >= 4,
        "expected incremental opening frames, got {opening_widths:?}"
    );
    assert_eq!(session.activity(), Activity::Destination);
    assert_eq!(
        session.destination_view().unwrap().phase,
        DestinationPhase::Choosing
    );
    assert_eq!(session.destination_view().unwrap().rows, [1, 2, 3, 4]);

    // Bare snapshot and field-layer paths refuse destination menu.
    assert_eq!(
        renderer.render(&session),
        Err(Unsupported::Mode("destination menu"))
    );
    assert_eq!(
        map_layer(&session, &pack),
        Err(Unsupported::Mode("destination menu"))
    );
    assert_eq!(
        field_layer(&session, &pack),
        Err(Unsupported::Mode("destination menu"))
    );
    assert_eq!(
        anim.sample(&session, None).field_layer(&pack),
        Err(Unsupported::Mode("destination menu"))
    );

    // Repeated draw and skipped-draw controls match identically without mutating session.
    let before = (
        session.main_frame_count(),
        session.runtime().rng_seed(),
        session.destination_view().cloned(),
    );
    let field = anim.sample(&session, None);
    let choosing = renderer.render_field(&field, &pack).unwrap();
    assert_eq!(renderer.render_field(&field, &pack).unwrap(), choosing);
    assert_eq!(
        (
            session.main_frame_count(),
            session.runtime().rng_seed(),
            session.destination_view().cloned(),
        ),
        before
    );
    let skipped = renderer
        .render_field(&twin_anim.sample(&twin, None), &pack)
        .unwrap();
    assert_eq!(choosing, skipped);
    choosing.covered(FULL).unwrap();

    // Wait for blink phase flip to prove planetary marker highlight toggles pixel (2, 0).
    let initial_blink = session.destination_view().unwrap().blink;
    for _ in 0..20 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
        if session.destination_view().unwrap().blink != initial_blink {
            break;
        }
    }
    assert_ne!(session.destination_view().unwrap().blink, initial_blink);
    let toggled = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    assert_ne!(
        choosing.pixel(2, 0),
        toggled.pixel(2, 0),
        "blink phase must toggle Dezolis marker highlight pixel"
    );

    // Menu movement & wrap edge: Up wraps 0 -> 3, Down wraps 3 -> 0.
    press_observed(&mut session, &mut anim, &mut scene, Button::Up);
    assert_eq!(session.destination_view().unwrap().cursor, 3);
    let at_3 = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    assert!(
        first_mismatch(&rgb(&toggled), &rgb(&at_3), region(LIST_RECT))
            .unwrap()
            .is_some()
    );
    press_observed(&mut session, &mut anim, &mut scene, Button::Down);
    assert_eq!(session.destination_view().unwrap().cursor, 0);

    // Negative perturbation: flip one pixel on the planetary map and locate it.
    let orig = at_3.pixel(100, 100).unwrap();
    let changed = [orig[0] ^ 0x80, orig[1], orig[2]];
    let mut perturbed = at_3.clone();
    perturbed.put(100, 100, changed);
    assert_eq!(
        first_mismatch(&rgb(&perturbed), &rgb(&at_3), region(FULL)).unwrap(),
        Some(Mismatch {
            x: 100,
            y: 100,
            left: changed,
            right: orig,
        })
    );

    // Confirm row 0 -> Confirmed (typing message) -> Closing -> Fading!
    press_observed(&mut session, &mut anim, &mut scene, Button::Speak);
    assert_eq!(
        session.destination_view().unwrap().phase,
        DestinationPhase::Confirmed
    );
    let mut saw_typed = false;
    let mut saw_closing = false;
    let mut fading_frames = Vec::new();
    for _ in 0..220 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
        let Some(view) = session.destination_view() else {
            break;
        };
        let frame = renderer
            .render_field(&anim.sample(&session, None), &pack)
            .unwrap();
        frame.covered(FULL).unwrap();
        if view.phase == DestinationPhase::Confirmed && !view.typed.is_empty() {
            saw_typed = true;
            assert!(
                first_mismatch(&rgb(&frame), &rgb(&choosing), region(PROMPT_RECT))
                    .unwrap()
                    .is_some()
            );
        } else if view.phase == DestinationPhase::Closing {
            saw_closing = true;
        } else if view.phase == DestinationPhase::Fading {
            fading_frames.push(frame);
            if fading_frames.len() >= 10 {
                break;
            }
        }
    }
    assert!(saw_typed, "confirm message must type into PROMPT_RECT");
    assert!(saw_closing, "confirm must transition through Closing");
    assert!(
        fading_frames.len() >= 2,
        "Fading must render live fading planetary map frames"
    );
    assert_ne!(
        first_mismatch(
            &rgb(&fading_frames[0]),
            &rgb(&choosing),
            region(PROMPT_RECT)
        )
        .unwrap(),
        None
    );

    // Cancel path on `twin`: Choosing -> Closing.
    press_observed(&mut twin, &mut twin_anim, &mut twin_scene, Button::Cancel);
    assert_eq!(
        twin.destination_view().unwrap().phase,
        DestinationPhase::Closing
    );
    renderer
        .render_field(&twin_anim.sample(&twin, None), &pack)
        .unwrap()
        .covered(FULL)
        .unwrap();
}

#[test]
fn destination_guards_refuse_missing_data_poison_cutscene_and_compose_post_reload_arrival() {
    // 1. Pack lacking ship_menu metadata is refused rather than blanked.
    let no_menu = psiv_testkit::scratch_dir("field-dest-no-menu");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), no_menu.path());
    let no_pack = PackOverlay::base(no_menu.path());
    let no_data = GameData::load(no_menu.path()).unwrap();
    let no_renderer = Renderer::load(&no_data, &no_pack).unwrap();
    let mut no_session = destination_session(no_menu.path(), true);
    let mut no_anim = FieldAnimation::default();
    let mut no_scene = SceneVisuals::default();
    no_anim.enter_field(&no_session);
    for _ in 0..20 {
        step_observed(&mut no_session, &mut no_anim, &mut no_scene, Pad::NEUTRAL);
    }
    enter_destination(&mut no_session, &mut no_anim, &mut no_scene);
    assert!(matches!(
        no_renderer.render_field(&no_anim.sample(&no_session, None), &no_pack),
        Err(Unsupported::Art(_))
    ));

    // 2. Missing list window record (id 9 for 4 rows) is refused rather than silently omitted.
    let missing_win = psiv_testkit::scratch_dir("field-dest-missing-window");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), missing_win.path());
    add_ship_menu(missing_win.path(), true);
    let win_pack = PackOverlay::base(missing_win.path());
    let win_data = GameData::load(missing_win.path()).unwrap();
    let win_renderer = Renderer::load(&win_data, &win_pack).unwrap();
    let mut win_session = destination_session(missing_win.path(), true);
    let mut win_anim = FieldAnimation::default();
    let mut win_scene = SceneVisuals::default();
    win_anim.enter_field(&win_session);
    for _ in 0..20 {
        step_observed(
            &mut win_session,
            &mut win_anim,
            &mut win_scene,
            Pad::NEUTRAL,
        );
    }
    enter_destination(&mut win_session, &mut win_anim, &mut win_scene);
    assert!(matches!(
        win_renderer.render_field(&win_anim.sample(&win_session, None), &win_pack),
        Err(Unsupported::Art(_))
    ));

    // 3. Poison flash during destination is refused.
    let ok = psiv_testkit::scratch_dir("field-dest-arrival");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), ok.path());
    add_ship_menu(ok.path(), false);
    add_arrival_travel_data(ok.path());
    let ok_pack = PackOverlay::base(ok.path());
    let ok_data = GameData::load(ok.path()).unwrap();
    let ok_renderer = Renderer::load(&ok_data, &ok_pack).unwrap();
    let mut ok_session = destination_session(ok.path(), true);
    let mut ok_anim = FieldAnimation::default();
    let mut ok_scene = SceneVisuals::default();
    ok_anim.enter_field(&ok_session);
    for _ in 0..20 {
        step_observed(&mut ok_session, &mut ok_anim, &mut ok_scene, Pad::NEUTRAL);
    }
    enter_destination(&mut ok_session, &mut ok_anim, &mut ok_scene);
    let mut poisoned = ok_anim.clone();
    poisoned.event(ok_session.runtime(), &RuntimeEvent::FieldPoisonFlash);
    assert!(matches!(
        ok_renderer.render_field(&poisoned.sample(&ok_session, None), &ok_pack),
        Err(Unsupported::Overlay(_))
    ));

    // 4. Post-FieldReload landing PlaceNameWindow composes over the reloaded field,
    //    while bare snapshot, non-destination panel cutscenes, and unobserved arrival are refused.
    let arrival_scene: DataSceneProgram = serde_json::from_value(json!({
        "format_version": 1,
        "event_id": 0x80F0u16,
        "name": "SandboxArrival",
        "ops": [
            {
                "op": "load_map",
                "map": 0x10,
                "prev_map": 0x11,
                "start_x": 12,
                "start_y": 8,
                "facing": "down",
                "align": 0,
                "clear_load_flags": 0
            },
            {"op": "return", "value": 0}
        ]
    }))
    .unwrap();
    let cutscene_scene: DataSceneProgram = serde_json::from_value(json!({
        "format_version": 1,
        "event_id": 0x80F1u16,
        "name": "SandboxCutscene",
        "ops": [
            {"op": "init_vram_and_cram"},
            {"op": "wait", "ticks": 10},
            {"op": "end"}
        ]
    }))
    .unwrap();
    let mut scenes = BTreeMap::new();
    scenes.insert(0x80F0u16, arrival_scene);
    scenes.insert(0x80F1u16, cutscene_scene);
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    let mut arr_session = Session::start(ok_data.clone())
        .with_mod_scenes(scenes.clone())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x11,
                map_index: 0x10,
                char_x: 12 * 16,
                char_y: 8 * 16,
            },
        })
        .unwrap();
    let mut cut_session = Session::start(ok_data)
        .with_mod_scenes(scenes)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x11,
                map_index: 0x10,
                char_x: 12 * 16,
                char_y: 8 * 16,
            },
        })
        .unwrap();
    let mut cut_anim = FieldAnimation::default();
    let mut cut_scene_vis = SceneVisuals::default();
    cut_anim.enter_field(&cut_session);
    for _ in 0..20 {
        step_observed(
            &mut cut_session,
            &mut cut_anim,
            &mut cut_scene_vis,
            Pad::NEUTRAL,
        );
    }
    assert!(cut_session.debug_start_event(0x80F1));
    for _ in 0..3 {
        step_observed(
            &mut cut_session,
            &mut cut_anim,
            &mut cut_scene_vis,
            Pad::NEUTRAL,
        );
    }
    assert!(cut_session.runtime().scene_active());
    assert_eq!(
        ok_renderer.render_field(&cut_anim.sample(&cut_session, None), &ok_pack),
        Err(Unsupported::Overlay("a panel cutscene"))
    );

    let mut arr_anim = FieldAnimation::default();
    let mut arr_scene = SceneVisuals::default();
    arr_anim.enter_field(&arr_session);
    for _ in 0..20 {
        step_observed(
            &mut arr_session,
            &mut arr_anim,
            &mut arr_scene,
            Pad::NEUTRAL,
        );
    }
    assert!(arr_session.debug_start_event(0x80F0));
    let mut saw_arrival = false;
    for _ in 0..200 {
        step_observed(
            &mut arr_session,
            &mut arr_anim,
            &mut arr_scene,
            Pad::NEUTRAL,
        );
        if arr_session
            .flight_view()
            .and_then(|f| f.arrival.as_deref())
            .is_some()
        {
            saw_arrival = true;
            break;
        }
    }
    assert!(
        saw_arrival,
        "zero-return cutscene must open PlaceNameWindow"
    );
    assert_eq!(
        arr_session.flight_view().unwrap().arrival.as_deref(),
        Some("SANDBOX")
    );
    assert_eq!(
        ok_renderer.render(&arr_session),
        Err(Unsupported::Mode("flight"))
    );
    let mut unobserved = FieldAnimation::default();
    unobserved.enter_field(&arr_session);
    unobserved.display.clear();
    assert!(matches!(
        ok_renderer.render_field(&unobserved.sample(&arr_session, None), &ok_pack),
        Err(Unsupported::Overlay(_))
    ));
    let field = arr_anim.sample(&arr_session, None);
    let arrival_frame = ok_renderer.render_field(&field, &ok_pack).unwrap();
    arrival_frame.covered(FULL).unwrap();
    let base = field.field_layer(&ok_pack).unwrap();
    let arrival_rect = Rect::new(24, 96, 104, 24);
    assert!(
        first_mismatch(
            &rgb(&arrival_frame),
            &Rgb {
                width: WIDTH,
                height: HEIGHT,
                pixels: base.rgb().to_vec(),
            },
            region(arrival_rect),
        )
        .unwrap()
        .is_some(),
        "arrival label window must overwrite the field"
    );
    assert_eq!(
        arrival_frame.pixel(200, 20),
        base.pixel(200, 20),
        "transparent region outside arrival window must show the reloaded field"
    );
}
