use std::fs;

use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::Rect;
use psiv_frame::animation::FieldAnimation;
use psiv_frame::palette::CramState;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::scene::planes::PlaneStatus;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::window::{GUILD_CLOSED_LINE, GUILD_DONE_LINE, WINDOW_LINE, WindowLine};
use psiv_frame::window_plane::{
    WindowLineFault, WindowLineOverrides, WindowPlane, recolor_surface,
};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, Session};
use serde_json::{Value, json};

use crate::{
    configured_plane, cram_from_session, decode_from, diff_count, diff_in, install_window_pal,
    line_words,
};

#[test]
fn guild_board_lines_1_2_3_live_unlit_overrides_and_negative_controls() {
    let scratch = crate::guild::guild_sandbox("window-plane-guild", true, false);
    let mut live_words = [0u16; 64];
    for (i, line) in live_words.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        line.copy_from_slice(&line_words(i as u16));
    }
    let path = scratch.join(crate::sandbox::TOWN_JSON);
    let mut map: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    map["map_update_palette"] = json!(live_words.to_vec());
    fs::write(&path, serde_json::to_vec_pretty(&map).unwrap()).unwrap();
    let mut session = crate::guild::guild_session(scratch.path(), 0x10, 10, 7);
    assert!(session.debug_start_event(0x0066));
    for _ in 0..200 {
        session.frame(Pad::NEUTRAL);
        if session
            .runtime()
            .dialogue_view()
            .is_some_and(|v| v.dismissable)
            && session.job_board_view().is_none_or(|b| b.rows.is_empty())
        {
            session.frame(Pad::new(Button::Speak));
            session.frame(Pad::NEUTRAL);
        }
        if session
            .job_board_view()
            .is_some_and(|b| b.columns == 16 && !b.rows.is_empty())
        {
            break;
        }
    }
    assert!(session.job_board_view().is_some());
    assert!(session.runtime().dialogue_view().is_some());

    let pack = PackOverlay::base(scratch.path());
    let mut plane = configured_plane(&session, &pack);

    let unlit_cram = CramState::default();
    let res = plane.sync(
        &session,
        &unlit_cram,
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    let unlit_rgba = match res.status {
        PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
        PlaneStatus::Hidden => panic!("guild board must draw unlit"),
    };

    let live_cram = cram_from_session(&session);
    assert!(live_cram.live());
    let res = plane.sync(
        &session,
        &live_cram,
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    let before_rgba = match res.status {
        PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
        PlaneStatus::Hidden => panic!("guild board must draw live"),
    };
    assert_eq!(before_rgba, unlit_rgba);

    for (line, other_line) in [
        (GUILD_DONE_LINE, WINDOW_LINE),
        (WINDOW_LINE, GUILD_DONE_LINE),
        (GUILD_CLOSED_LINE, WINDOW_LINE),
    ] {
        let mut hide_ov = WindowLineOverrides::default();
        hide_ov.hidden_lines[line] = true;
        let hidden = match plane
            .sync(&session, &live_cram, &hide_ov, decode_from(&pack))
            .status
        {
            PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
            PlaneStatus::Hidden => {
                panic!("other guild lines must stay visible when hiding line {line}")
            }
        };
        assert!(
            diff_count(&before_rgba, &hidden) > 0,
            "line {line} must have non-empty footprint"
        );

        let inverted: [u16; 16] =
            std::array::from_fn(|i| live_cram.words()[line * 16 + i] ^ 0x0EEE);
        let mut live_ov = WindowLineOverrides::default();
        live_ov.live[line] = Some(inverted);
        let during = match plane
            .sync(&session, &live_cram, &live_ov, decode_from(&pack))
            .status
        {
            PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
            PlaneStatus::Hidden => panic!("guild board must stay visible"),
        };
        assert!(
            diff_count(&before_rgba, &during) > 0,
            "line {line} override must change pixels"
        );

        // The row geometry and the expected palette numbers come from
        // the fixture, independent of the plane's own layer assignments.
        let changed = |rect| diff_in(&before_rgba, &during, rect);
        match line {
            1 | 3 => {
                let row = if line == 1 {
                    crate::guild::DONE_ROW
                } else {
                    crate::guild::CLOSED_ROW
                };
                assert_eq!(
                    changed(row),
                    diff_count(&before_rgba, &during),
                    "line {line} must change only its assigned guild row"
                );
                assert_eq!(
                    diff_in(&before_rgba, &hidden, row),
                    diff_count(&before_rgba, &hidden),
                    "hiding line {line} must remove only its assigned row"
                );
            }
            2 => assert!(
                changed(crate::guild::OPEN_ROW) > 0,
                "line 2 must reach the open row"
            ),
            _ => panic!("unexpected guild line {line}"),
        }

        let mut hidden_during_ov = hide_ov.clone();
        hidden_during_ov.live[line] = Some(inverted);
        let hidden_during = match plane
            .sync(&session, &live_cram, &hidden_during_ov, decode_from(&pack))
            .status
        {
            PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
            PlaneStatus::Hidden => panic!("other guild lines must stay visible"),
        };
        assert_eq!(
            hidden_during, hidden,
            "line {line} override leaked onto another line"
        );

        let mut unbind_ov = live_ov.clone();
        unbind_ov.debug_fault = Some(WindowLineFault::UnbindLine(line));
        let unbound = match plane
            .sync(&session, &live_cram, &unbind_ov, decode_from(&pack))
            .status
        {
            PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
            PlaneStatus::Hidden => panic!("guild board must stay visible"),
        };
        assert_ne!(
            unbound, during,
            "UnbindLine({line}) must differ from bound override"
        );

        let mut rebind_ov = live_ov.clone();
        rebind_ov.debug_fault = Some(WindowLineFault::RebindLine {
            from: line,
            to: other_line,
        });
        let rebound = match plane
            .sync(&session, &live_cram, &rebind_ov, decode_from(&pack))
            .status
        {
            PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
            PlaneStatus::Hidden => panic!("guild board must stay visible"),
        };
        assert_ne!(
            rebound, during,
            "RebindLine({line} -> {other_line}) must differ from bound override"
        );
    }
}

#[test]
fn yes_no_choice_renders_on_lit_cram_while_strict_renderer_still_refuses() {
    let scratch = psiv_testkit::scratch_dir("window-plane-choice");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());

    let mut baked = line_words(2);
    baked[0] = 0;
    baked[1] = 0;
    let mut live_words = [0u16; 64];
    for l in 0..4u16 {
        live_words[l as usize * 16..l as usize * 16 + 16].copy_from_slice(&line_words(l));
    }
    live_words[32..48].copy_from_slice(&baked);
    install_window_pal(scratch.path(), baked, Some(live_words));

    // The starter pack has no choice window. Mount a synthetic 7 by 6
    // window so we exercise its actual MenuFont blits beside the dialogue.
    let window_path = scratch.join("dialogue/window.json");
    let mut windows: Value = serde_json::from_slice(&fs::read(&window_path).unwrap()).unwrap();
    windows["windows"] = json!([{
        "index":0,"name":"yes_no","width_cells":7,"height_cells":6,
        "rect":{"x":224,"y":112,"width":56,"height":48}
    }]);
    fs::write(&window_path, serde_json::to_vec_pretty(&windows).unwrap()).unwrap();

    let trees_path = scratch.join("dialogue/trees.json");
    let mut trees: Value = serde_json::from_slice(&fs::read(&trees_path).unwrap()).unwrap();
    trees["trees"][0]["entries"][0] = json!({
        "id": 0,
        "pages": [{"end": "choice", "lines": ["Continue?"]}],
        "segments": [
            {"text": "Continue?"},
            {"code": "0xF5", "ctrl": "yes_no", "operands": [0, 1], "yes_entry": 0, "no_entry": 1}
        ],
        "text": "Continue?"
    });
    fs::write(&trees_path, serde_json::to_vec_pretty(&trees).unwrap()).unwrap();

    // Put an opaque colour-0 black pixel inside 'Y' in MenuFont so strict
    // Renderer::draw_dialogue rejects it on lit CRAM, while WindowPlane maps it
    // through live[1].
    let mf_path = scratch.join("dialogue/menu_font.png");
    let mf_bytes = fs::read(&mf_path).unwrap();
    let mf_decoded = png::decode(&mf_bytes).unwrap();
    let mut mf_pixels = mf_decoded.pixels.clone();
    let (x, y) = psiv_frame::menu_font::retail_glyphs()[&'Y'];
    mf_pixels[y as usize * mf_decoded.width + x as usize] = 0;
    let encoded_mf = png::encode_indexed(
        mf_decoded.width as u32,
        mf_decoded.height as u32,
        &mf_pixels,
        &baked.map(cram_rgb),
        &[],
    )
    .unwrap();
    fs::write(&mf_path, encoded_mf).unwrap();

    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let npc0 = Session::start(data.clone())
        .field()
        .unwrap()
        .runtime()
        .map()
        .npcs()[0]
        .cell;
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    let mut session = Session::start(data.clone())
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
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let _ = anim.enter_field(&session);
    for _ in 0..60 {
        anim.begin_tick(&mut scene, Some(session.activity()));
        let f = session.frame(Pad::NEUTRAL);
        anim.observe(&session, &f).unwrap();
    }
    anim.begin_tick(&mut scene, Some(session.activity()));
    let f = session.frame(Pad::new(Button::Up));
    anim.observe(&session, &f).unwrap();
    anim.begin_tick(&mut scene, Some(session.activity()));
    let f = session.frame(Pad::new(Button::Speak));
    anim.observe(&session, &f).unwrap();
    for _ in 0..60 {
        anim.begin_tick(&mut scene, Some(session.activity()));
        let f = session.frame(Pad::NEUTRAL);
        anim.observe(&session, &f).unwrap();
        if session
            .runtime()
            .dialogue_view()
            .is_some_and(|v| v.choice.is_some_and(|c| c.ready))
        {
            break;
        }
    }
    assert!(
        session
            .runtime()
            .dialogue_view()
            .is_some_and(|v| v.choice.is_some_and(|c| c.ready)),
        "YES/NO choice must be ready"
    );

    let mut plane = configured_plane(&session, &pack);
    let mut cram = cram_from_session(&session);
    let mut tinted = *cram.words();
    tinted[32 + 1] = 0x00EE;
    cram.update(true, &tinted, cram.revision() + 1);
    let res = plane.sync(
        &session,
        &cram,
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    let rgba = match res.status {
        PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
        PlaneStatus::Hidden => panic!("choice window must be visible"),
    };
    // Sample exactly the edited top-left pixel of Y. Black also occurs
    // in the dialogue, so searching the surface for yellow can pass even
    // if the choice was never drawn.
    let sample = (112 + 8) * psiv_frame::WIDTH + 224 + 16;
    let [r, g, b] = cram_rgb(0x00EE);
    assert_eq!(rgba.as_chunks::<4>().0[sample], [r, g, b, 255]);
    let raw = plane.sync(
        &session,
        &cram_from_session(&session),
        &WindowLineOverrides::default(),
        decode_from(&pack),
    );
    let PlaneStatus::Ready {
        surface,
        changed: true,
    } = raw.status
    else {
        panic!("restoring the palette must redraw the choice");
    };
    assert_eq!(surface.rgba().as_chunks::<4>().0[sample], [0, 0, 0, 255]);

    let renderer = Renderer::load(&data, &pack).unwrap();
    anim.begin_tick(&mut scene, Some(session.activity()));
    let f = session.frame(Pad::NEUTRAL);
    let animated = anim.observe(&session, &f).unwrap();
    let Err(strict_err) = renderer.render_field(&animated, &pack) else {
        panic!("strict Renderer must keep refusing opaque colour 0 on lit CRAM");
    };
    assert!(
        matches!(strict_err, Unsupported::Art(ref msg) if msg.contains("MenuFont opaque colour 0")),
        "unexpected strict error: {strict_err:?}"
    );
}

#[test]
fn translucent_rgba_mod_art_preserved_while_strict_overlays_refuse() {
    let scratch = psiv_testkit::scratch_dir("window-plane-translucent");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let baked = line_words(2);
    let mut words = [0u16; 64];
    for l in 0..4u16 {
        words[l as usize * 16..l as usize * 16 + 16].copy_from_slice(&line_words(l));
    }
    install_window_pal(scratch.path(), baked, Some(words));

    let mut surf = Surface::default();
    let baked5 = cram_rgb(baked[5]);
    let target5 = cram_rgb(0x0E0E);
    let sheet = Sheet::from_rgba(
        3,
        1,
        vec![
            baked5[0], baked5[1], baked5[2], 0, baked5[0], baked5[1], baked5[2], 128, baked5[0],
            baked5[1], baked5[2], 255,
        ],
    )
    .unwrap();
    surf.blit(&sheet, sheet.bounds(), Rect::new(0, 0, 3, 1))
        .unwrap();
    let mut live = baked;
    live[5] = 0x0E0E;
    let line = WindowLine { baked, live };
    recolor_surface(&mut surf, Some(&line));
    let px = surf.rgba().as_chunks::<4>().0;
    assert_eq!(px[0], [0, 0, 0, 0]);
    assert_eq!(px[1], [target5[0], target5[1], target5[2], 128]);
    assert_eq!(px[2], [target5[0], target5[1], target5[2], 255]);

    let pack = PackOverlay::base(scratch.path());
    let mut session = Session::start(GameData::load(scratch.path()).unwrap())
        .field()
        .unwrap();
    for _ in 0..40 {
        session.frame(Pad::NEUTRAL);
    }
    session.open_camp_menu();
    session.frame(Pad::NEUTRAL);

    let mut plane = WindowPlane::default();
    let diag = plane.configure(session.runtime().dialogue_pack(), &pack, |path| {
        let mut s = Sheet::read_rgba(&pack, path).ok()?;
        if path == "dialogue/window.png" {
            let mut rgba = s.rgba().to_vec();
            for chunk in rgba.as_chunks_mut::<4>().0 {
                if chunk[3] == 255 {
                    chunk[3] = 128;
                }
            }
            s = Sheet::from_rgba(s.bounds().width, s.bounds().height, rgba)?;
        }
        Some(s)
    });
    assert!(diag.errors.is_empty());

    let cram = cram_from_session(&session);
    let mut overrides = WindowLineOverrides::default();
    overrides.live[WINDOW_LINE] = Some(live);
    let res = plane.sync(&session, &cram, &overrides, decode_from(&pack));
    let rgba = match res.status {
        PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
        PlaneStatus::Hidden => panic!("camp menu must draw with translucent mod art"),
    };
    assert!(
        rgba.as_chunks::<4>().0.iter().any(|&p| p[3] == 128),
        "translucent mod pixels must keep straight alpha 128"
    );

    let win_path = scratch.join("dialogue/window.png");
    let win_bytes = fs::read(&win_path).unwrap();
    let decoded = png::decode(&win_bytes).unwrap();
    let rgba_trns: Vec<u8> = (0..16).map(|i| if i == 0 { 0 } else { 128 }).collect();
    let palette = baked.map(cram_rgb);
    let translucent_png = crate::raw_png::RawPng {
        width: decoded.width as u32,
        height: decoded.height as u32,
        colour: 3,
        depth: 8,
        plte: Some(palette.as_flattened()),
        trns: Some(&rgba_trns),
        pixels: &decoded.pixels,
    }
    .encode();
    fs::write(&win_path, translucent_png).unwrap();
    let strict_data = GameData::load(scratch.path()).unwrap();
    let strict_pack = PackOverlay::base(scratch.path());
    let decoded = Sheet::read_rgba(&strict_pack, "dialogue/window.png").unwrap();
    assert!(
        decoded
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] == 128)
    );
    // The strict renderer rejects tRNS when decoding the indexed strip, before any draw.
    let Err(err) = Renderer::load(&strict_data, &strict_pack) else {
        panic!("strict indexed artwork must reject translucent window pixels");
    };
    assert!(err.0.contains("partial alpha 128"), "{err:?}");
}
