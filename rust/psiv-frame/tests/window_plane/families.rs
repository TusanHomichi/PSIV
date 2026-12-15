use std::fs;

use psiv_core::{CharId, Flag, GameState, RetailLocation, RetailSave};
use psiv_data::{GameData, PackOverlay};
use psiv_frame::scene::planes::PlaneStatus;
use psiv_frame::surface::Sheet;
use psiv_frame::window::WINDOW_LINE;
use psiv_frame::window_plane::WindowLineOverrides;
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_runtime::{Button, DestinationPhase, Pad, Session};
use serde_json::{Value, json};

use crate::{
    configured_plane, count_opaque_in, cram_from_session, decode_from, diff_count, diff_in,
    install_window_pal, line_words, sandbox,
};

#[test]
fn camp_dirty_key_line0_isolation_and_title_hiding() {
    let scratch = psiv_testkit::scratch_dir("window-plane-camp");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let baked = line_words(2);
    let mut words = [0u16; 64];
    for l in 0..4u16 {
        words[l as usize * 16..l as usize * 16 + 16].copy_from_slice(&line_words(l));
    }
    install_window_pal(scratch.path(), baked, Some(words));

    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let mut session = Session::start(data).field().unwrap();
    for _ in 0..60 {
        session.frame(Pad::NEUTRAL);
    }
    let mut plane = configured_plane(&session, &pack);
    let mut cram = cram_from_session(&session);
    let overrides = WindowLineOverrides::default();

    // Bare field: hidden.
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    assert!(matches!(res.status, PlaneStatus::Hidden));

    // Open camp menu: draws and reports changed = true.
    session.open_camp_menu();
    session.frame(Pad::NEUTRAL);
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    let first_rgba = match res.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed, "first camp frame must redraw");
            surface.rgba().to_vec()
        }
        PlaneStatus::Hidden => panic!("camp menu must be visible"),
    };
    assert!(count_opaque_in(&first_rgba, Rect::new(0, 0, WIDTH as i32, HEIGHT as i32)) > 0);

    // Stationary repeat: changed = false.
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    assert!(matches!(
        res.status,
        PlaneStatus::Ready { changed: false, .. }
    ));

    // Changing CRAM line 0 (water/lava cycle) must NOT redraw a line-2 window.
    let mut line0_words = *cram.words();
    line0_words[3] ^= 0x0222;
    cram.update(true, &line0_words, cram.revision() + 1);
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    assert!(matches!(
        res.status,
        PlaneStatus::Ready { changed: false, .. }
    ));

    // Changing CRAM line 2 MUST redraw and change pixels.
    let mut line2_words = *cram.words();
    for w in &mut line2_words[32..48] {
        *w ^= 0x0EEE;
    }
    cram.update(true, &line2_words, cram.revision() + 1);
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    match res.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed, "line-2 CRAM change must redraw");
            assert!(diff_count(&first_rgba, surface.rgba()) > 0);
        }
        PlaneStatus::Hidden => panic!("camp menu must stay visible"),
    }

    // Invalidate/reconfigure forces fresh redraw.
    plane.configure(session.runtime().dialogue_pack(), &pack, decode_from(&pack));
    assert!(plane.rgba().iter().all(|&b| b == 0));
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    assert!(matches!(
        res.status,
        PlaneStatus::Ready { changed: true, .. }
    ));

    // Closing camp menu hides the plane.
    session.frame(Pad::new(Button::Cancel));
    session.frame(Pad::NEUTRAL);
    for _ in 0..30 {
        session.frame(Pad::NEUTRAL);
    }
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    assert!(matches!(res.status, PlaneStatus::Hidden));

    assert!(plane.rgba().iter().all(|&b| b == 0));
    session.open_camp_menu();
    session.frame(Pad::NEUTRAL);
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    assert!(matches!(
        res.status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(plane.rgba().iter().any(|&b| b != 0));

    // Title mode must remove a previously visible window, even on a direct switch.
    let title_session = Session::start(GameData::load(scratch.path()).unwrap())
        .power_on()
        .unwrap();
    let res = plane.sync(&title_session, &cram, &overrides, decode_from(&pack));
    assert!(matches!(res.status, PlaneStatus::Hidden));
    assert!(plane.rgba().iter().all(|&b| b == 0));
}

#[test]
fn shop_destination_and_world_map_families_compose_and_isolate_line2() {
    let scratch = crate::shop::shop_sandbox("window-plane-modals", true);
    let baked = line_words(2);
    let mut words = [0u16; 64];
    for (i, line) in words.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        line.copy_from_slice(&line_words(i as u16));
    }
    install_window_pal(scratch.path(), baked, Some(words));
    crate::destination::add_ship_menu(scratch.path(), false);
    let pack = PackOverlay::base(scratch.path());

    // 1. Shop family.
    let mut shop_session = Session::start(GameData::load(scratch.path()).unwrap())
        .field()
        .unwrap();
    for _ in 0..40 {
        shop_session.frame(Pad::NEUTRAL);
    }
    assert!(shop_session.open_shop_counter(1));
    shop_session.frame(Pad::NEUTRAL);
    let mut plane = configured_plane(&shop_session, &pack);
    let cram = cram_from_session(&shop_session);
    let res = plane.sync(
        &shop_session,
        &cram,
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    assert!(matches!(
        res.status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(count_opaque_in(plane.rgba(), Rect::new(48, 56, 48, 48)) > 0);

    // 2. Destination page: hiding line 2 hides windows while keeping planetary map.
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    game.set(Flag::event(0xC6)).unwrap();
    let mut dest_session = Session::start(GameData::load(scratch.path()).unwrap())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x10,
                map_index: 0x10,
                char_x: 160,
                char_y: 112,
            },
        })
        .unwrap();
    assert!(dest_session.debug_start_event(0x800D));
    for _ in 0..180 {
        dest_session.frame(Pad::NEUTRAL);
        if dest_session
            .destination_view()
            .is_some_and(|v| v.phase == DestinationPhase::Choosing && v.prompt_ready)
        {
            break;
        }
    }
    assert!(dest_session.destination_view().is_some());
    let dest_cram = cram_from_session(&dest_session);
    let res = plane.sync(
        &dest_session,
        &dest_cram,
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    let dest_before = match res.status {
        PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
        PlaneStatus::Hidden => panic!("destination page must be visible"),
    };
    let mut hidden_ov = WindowLineOverrides::default();
    hidden_ov.hidden_lines[WINDOW_LINE] = true;
    let res = plane.sync(&dest_session, &dest_cram, &hidden_ov, decode_from(&pack));
    let dest_hidden = match res.status {
        PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
        PlaneStatus::Hidden => panic!("planetary map must remain visible when line 2 is hidden"),
    };
    assert!(
        diff_in(&dest_before, &dest_hidden, Rect::new(8, 8, 128, 48)) > 0,
        "hiding line 2 must remove destination prompt window"
    );
    assert_eq!(
        diff_in(&dest_before, &dest_hidden, Rect::new(0, 0, 8, 8)),
        0,
        "planetary map outside windows must stay intact"
    );
    let mut hidden_during_ov = hidden_ov.clone();
    hidden_during_ov.live[WINDOW_LINE] = Some(baked.map(|w| w ^ 0x0EEE));
    let res = plane.sync(
        &dest_session,
        &dest_cram,
        &hidden_during_ov,
        decode_from(&pack),
    );
    match res.status {
        PlaneStatus::Ready { surface, .. } => {
            assert_eq!(surface.rgba(), dest_hidden.as_slice());
        }
        PlaneStatus::Hidden => panic!("planetary map must remain visible"),
    }

    // 3. WorldMap family: opaque overview + line 2 label box.
    let wrap = sandbox::wrapping_sandbox("window-plane-world-map", 16, 16, json!([]));
    crate::world_map::add_world_maps(wrap.path());
    install_window_pal(wrap.path(), baked, None);

    let mut wm_session = sandbox::world_session(wrap.path(), 10, 7);
    for _ in 0..20 {
        wm_session.frame(Pad::NEUTRAL);
    }
    assert!(wm_session.open_world_map());
    assert!(
        wm_session.world_map_view().is_some(),
        "world map view must open"
    );
    let wrap_pack = PackOverlay::base(wrap.path());
    let mut wm_plane = configured_plane(&wm_session, &wrap_pack);
    let wm_cram = cram_from_session(&wm_session);
    let res = wm_plane.sync(
        &wm_session,
        &wm_cram,
        &WindowLineOverrides::default(),
        decode_from(&wrap_pack),
    );
    let wm_before = match res.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            surface.rgba().to_vec()
        }
        PlaneStatus::Hidden => panic!("world map must be visible"),
    };
    let res = wm_plane.sync(&wm_session, &wm_cram, &hidden_ov, decode_from(&wrap_pack));
    let wm_hidden = match res.status {
        PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
        PlaneStatus::Hidden => panic!("world map background must stay visible when label hidden"),
    };
    assert!(
        diff_in(&wm_before, &wm_hidden, Rect::new(8, 8, 72, 24)) > 0,
        "hiding line 2 must hide the world map label box"
    );
}

#[test]
fn missing_portrait_and_glyph_are_non_fatal_and_draws_stay_immutable() {
    let scratch = psiv_testkit::scratch_dir("window-plane-diag");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let trees_path = scratch.join("dialogue/trees.json");
    let mut trees: Value = serde_json::from_slice(&fs::read(&trees_path).unwrap()).unwrap();
    trees["trees"][0]["entries"][0] = json!({
        "id": 0,
        "pages": [{"end": "end", "lines": ["Hi"]}],
        "segments": [
            {"code": "0xF4", "ctrl": "portrait", "id": 1, "operands": [1]},
            {"text": "Hi"}
        ],
        "text": "Hi"
    });
    fs::write(&trees_path, serde_json::to_vec_pretty(&trees).unwrap()).unwrap();

    let base_data = GameData::load(scratch.path()).unwrap();
    let npc0 = Session::start(base_data.clone())
        .field()
        .unwrap()
        .runtime()
        .map()
        .npcs()[0]
        .cell;
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    let mut session = Session::start(base_data)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0x10,
                map_index: 0x10,
                char_x: npc0.x * 16,
                char_y: (npc0.y + 1) * 16,
            },
        })
        .unwrap();
    for _ in 0..30 {
        session.frame(Pad::NEUTRAL);
    }
    session.frame(Pad::new(Button::Up));
    session.frame(Pad::new(Button::Speak));
    for _ in 0..30 {
        session.frame(Pad::NEUTRAL);
    }
    assert!(session.runtime().dialogue_view().is_some());

    let pack = PackOverlay::base(scratch.path());
    // Loaded dialogue is validated. Simulate a missing glyph in the independently
    // configured rendering assets, leaving the session's text and font intact.
    let mut art = (*session.runtime().dialogue_pack()).clone();
    assert!(art.font.by_char.remove(&'i').is_some());
    let mut plane = psiv_frame::window_plane::WindowPlane::default();
    let diag = plane.configure(&art, &pack, decode_from(&pack));
    assert!(diag.errors.is_empty());
    assert_eq!(plane.portrait_cache().0, 0);
    assert!(plane.portrait_cache().1 >= 2);

    let cram = cram_from_session(&session);
    let res = plane.sync(&session, &cram, &WindowLineOverrides::default(), |path| {
        if path.contains("portraits/") {
            None
        } else {
            Sheet::read_rgba(&pack, path).ok()
        }
    });
    assert!(
        matches!(res.status, PlaneStatus::Ready { changed: true, .. }),
        "missing portrait/glyph must remain non-fatal"
    );
    assert!(
        res.diagnostics
            .errors
            .iter()
            .any(|e| e.contains("cannot load")),
        "missing portrait must be reported: {:?}",
        res.diagnostics.errors
    );
    assert!(
        res.diagnostics
            .errors
            .iter()
            .any(|e| e.contains("no glyph")),
        "missing glyph must be reported: {:?}",
        res.diagnostics.errors
    );

    let before_view = session.runtime().dialogue_view();
    let before_cram = cram.clone();
    let first = plane.rgba().to_vec();
    let repeat = plane.sync(
        &session,
        &cram,
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    assert!(matches!(
        repeat.status,
        PlaneStatus::Ready { changed: false, .. }
    ));
    assert_eq!(plane.rgba(), first.as_slice());
    assert_eq!(session.runtime().dialogue_view(), before_view);
    assert_eq!(cram, before_cram);

    let mut plane2 = configured_plane(&session, &pack);
    let _ = plane2.sync(
        &session,
        &cram,
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    assert_eq!(plane2.portrait_cache().0, 1);
}
