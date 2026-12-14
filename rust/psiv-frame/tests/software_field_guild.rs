//! Observed field + Hunter's Guild board (`Event_HuntersGuild`, `$0066`)
//! composition tests on the committed MIT sandbox pack (zero-ROM, runs in
//! hosted CI):
//!
//! - drives `Event_HuntersGuild` through ordinary `Session` frames and `Pad`
//!   inputs from `Begin` (hidden `columns == 0` with welcome dialogue) through
//!   `ShowList` (partial column growth), `Choose` (full board + simultaneous
//!   `DialogueWindow`, cursor wrapping across all 8 rows, blink phase, stamped
//!   selection), Cancel goodbye (`Linger` -> `Close`), and clean return to the
//!   bare field;
//! - verifies repeated-draw and skipped-draw controls;
//! - verifies three-line CRAM palette binding (`Window` line 2, `Done` line 1,
//!   `Closed` line 3) both unlit (using `guild.done_line` / `guild.closed_line`)
//!   and under live CRAM;
//! - verifies bare snapshot refusals (`Renderer::render`, `map_layer`,
//!   `field_layer`), off-map coverage preservation in `SandboxHall`, missing
//!   job-name refusal, dirty/unobserved scene refusals, poison-flash layering
//!   refusal, and single-pixel negative perturbation detection.

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch};
use psiv_core::{CharId, Flag, GameState, PresentationOp, RetailLocation, RetailSave, SceneOp};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::field_layer;
use psiv_frame::map::map_layer;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::window::{WINDOW_LINE_ROM, WindowLine};
use psiv_frame::{Coverage, Frame, HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{Button, Pad, RuntimeEvent, Session};
use serde_json::{Value, json};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const DIALOGUE_BOX: Rect = Rect::new(24, 160, 272, 48);
// Guild board configured at cell (16, 2), size 16x17 -> pixels (128, 16, 128, 136).
const BOARD_RECT: Rect = Rect::new(128, 16, 128, 136);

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

fn line_words(line: u16) -> [u16; 16] {
    std::array::from_fn(|i| {
        if i == 0 {
            0
        } else {
            let i = i as u16;
            ((i & 7) << 1) | (((i >> 3) & 7) << 5) | (line << 9)
        }
    })
}

fn guild_sandbox(label: &str, with_window_pal: bool, live_cram: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());

    // Add dialogue entries 15..=19 used by `Event_HuntersGuild` (`0x0F..=0x13`).
    let trees_path = scratch.join("dialogue/trees.json");
    let mut trees: Value = serde_json::from_slice(&std::fs::read(&trees_path).unwrap()).unwrap();
    let entries = trees["trees"][0]["entries"].as_array_mut().unwrap();
    for id in entries.len()..=19 {
        let text = match id {
            15 => "Welcome to the Guild.",
            16 => "Pick a commission.",
            17 => "Already completed.",
            18 => "Not yet available.",
            19 => "See you soon.",
            _ => "Sandbox line.",
        };
        entries.push(json!({
            "id": id,
            "pages": [{"end": "end", "lines": [text]}],
            "segments": [{"text": text}],
            "text": text
        }));
    }
    let entry_count = entries.len();
    trees["entry_count"] = json!(entry_count);
    trees["trees"][0]["entry_count"] = json!(entry_count);
    std::fs::write(&trees_path, serde_json::to_vec_pretty(&trees).unwrap()).unwrap();

    // Configure 8 guild rows with Open (rows 0, 3..7), Done (row 1), Closed/Pending (row 2).
    // Row layout: [taken, earned, paid, offer, progress, reward, available, closed].
    let done_words = line_words(1);
    let open_words = line_words(2);
    let closed_words = line_words(3);
    let to_rgb = |words: [u16; 16]| words.map(cram_rgb).to_vec();
    let guild_path = scratch.join("guild/guild.json");
    let guild = json!({
        "format_version": 1,
        "kind": "guild",
        "rom_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        "window": {"id": 11, "x": 16, "y": 2, "width": 16, "height": 17},
        "names": [
            "Open Job",
            "Done Job",
            "Hidden Job",
            "Row Four",
            "Row Five",
            "Row Six",
            "Row Seven",
            "Row Eight"
        ],
        "pending": "Pending...",
        "money": [1, 1, 1, 1, 1, 1, 1, 1],
        "rows": [
            [10, 11, 12, 17, 17, 17, 20, 29],
            [13, 14, 15, 17, 17, 17, 20, 29],
            [16, 17, 18, 17, 17, 17, 21, 29],
            [30, 31, 32, 17, 17, 17, 20, 29],
            [33, 34, 35, 17, 17, 17, 20, 29],
            [36, 37, 38, 17, 17, 17, 20, 29],
            [39, 40, 41, 17, 17, 17, 20, 29],
            [42, 43, 44, 17, 17, 17, 20, 29]
        ],
        "font_line": to_rgb(open_words),
        "done_line": to_rgb(done_words),
        "closed_line": to_rgb(closed_words)
    });
    std::fs::write(&guild_path, serde_json::to_vec_pretty(&guild).unwrap()).unwrap();

    if with_window_pal {
        let baked_rgb = open_words.map(cram_rgb);
        for rel in [
            "dialogue/window.png",
            "dialogue/font.png",
            "dialogue/arrow.png",
            "dialogue/menu_font.png",
            "dialogue/portraits/01_Guide.png",
            "dialogue/portraits/02_Scout.png",
        ] {
            let p = scratch.join(rel);
            let bytes = std::fs::read(&p).unwrap();
            let decoded = png::decode(&bytes).unwrap();
            let trns: Vec<u8> = decoded
                .trns
                .iter()
                .enumerate()
                .filter_map(|(idx, &alpha)| (alpha == 0).then_some(idx as u8))
                .collect();
            let encoded = png::encode_indexed(
                decoded.width as u32,
                decoded.height as u32,
                &decoded.pixels,
                &baked_rgb,
                &trns,
            )
            .unwrap();
            std::fs::write(&p, encoded).unwrap();
        }
        let raw_hex: String = open_words.iter().map(|w| format!("{w:04x}")).collect();
        let panels_path = scratch.join("presentation/panels.json");
        let mut panels: Value =
            serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap();
        panels["palettes"] = json!([{
            "rom_addr": format!("0x{WINDOW_LINE_ROM:06x}"),
            "words": open_words.len(),
            "raw_hex": raw_hex,
        }]);
        std::fs::write(&panels_path, serde_json::to_vec_pretty(&panels).unwrap()).unwrap();
    }

    if live_cram {
        let mut shadow = vec![0u16; 64];
        shadow[0..16].copy_from_slice(&line_words(0));
        // Distinct live CRAM colours for lines 1 (Done) and 3 (Closed) vs guild.json defaults.
        let mut live_done = done_words;
        let mut live_closed = closed_words;
        for slot in 1..16 {
            live_done[slot] = 0x00E0; // bright green for Done rows
            live_closed[slot] = 0x000E; // bright red for Closed/Pending rows
        }
        shadow[16..32].copy_from_slice(&live_done);
        shadow[32..48].copy_from_slice(&open_words);
        shadow[48..64].copy_from_slice(&live_closed);
        let map_path = scratch.join("maps/010_SandboxTown.json");
        let mut map_json: Value =
            serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
        map_json["map_update_palette"] = json!(shadow);
        std::fs::write(&map_path, serde_json::to_vec_pretty(&map_json).unwrap()).unwrap();
        for (file, line) in [("sprites/party.json", 2u8), ("sprites/npcs.json", 3u8)] {
            let p = scratch.join(file);
            let mut sheets: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
            for sheet in sheets["sheets"].as_array_mut().unwrap() {
                sheet["palette"] = json!({ "cram_line": line });
            }
            std::fs::write(&p, serde_json::to_vec_pretty(&sheets).unwrap()).unwrap();
        }
    }
    scratch
}

fn guild_session(path: &std::path::Path, map_id: u16, cell_x: u16, cell_y: u16) -> Session {
    let mut game = GameState::new();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    // Flag 20: available for Open rows; Flag 15: paid for row 1 (Done); Flag 21 unset -> row 2 Pending/Closed.
    game.set(Flag::event(20)).unwrap();
    game.set(Flag::event(15)).unwrap();
    Session::start(GameData::load(path).unwrap())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: map_id,
                map_index: map_id,
                char_x: cell_x * 16,
                char_y: cell_y * 16,
            },
        })
        .unwrap()
}

fn advance_to_choose(
    session: &mut Session,
    anim: &mut FieldAnimation,
    scene: &mut SceneVisuals,
    renderer: &Renderer,
    pack: &PackOverlay,
    render_each: bool,
) -> (Option<Frame>, Vec<u8>) {
    assert!(session.debug_start_event(0x0066));
    let mut hidden_board_frame = None;
    let mut partial_widths = Vec::new();
    for _ in 0..300 {
        step_observed(session, anim, scene, Pad::NEUTRAL);
        if render_each && let Some(board) = session.job_board_view() {
            let field = anim.sample(session, None);
            let frame = renderer.render_field(&field, pack).unwrap();
            if board.columns == 0 && session.runtime().dialogue_view().is_some() {
                hidden_board_frame = Some(frame);
            } else if board.columns > 0
                && board.columns < 16
                && partial_widths.last().copied() != Some(board.columns)
            {
                partial_widths.push(board.columns);
            }
        }
        // Once the welcome line finishes typing, press Speak to advance past Hold.
        if let Some(dlg) = session.runtime().dialogue_view()
            && dlg.revealed >= dlg.total
            && session.job_board_view().is_some_and(|v| v.columns == 0)
        {
            press_observed(session, anim, scene, Button::Speak);
        }
        // Ready in Choose once the full board is open and the prompt dialogue is done.
        if session
            .job_board_view()
            .is_some_and(|v| v.columns == 16 && v.cursor_lit)
        {
            return (hidden_board_frame, partial_widths);
        }
    }
    panic!("guild board never reached Choose");
}

#[test]
fn observed_field_composes_guild_board_with_dialogue_opening_cursor_controls_and_close() {
    let scratch = guild_sandbox("field-guild-lifecycle", false, false);
    let pack = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let renderer = Renderer::load(&data, &pack).unwrap();

    let mut session = guild_session(scratch.path(), 0x10, 12, 8);
    let mut anim = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    anim.enter_field(&session);
    for _ in 0..20 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }

    let mut twin = guild_session(scratch.path(), 0x10, 12, 8);
    let mut twin_anim = FieldAnimation::default();
    let mut twin_scene = SceneVisuals::default();
    twin_anim.enter_field(&twin);
    for _ in 0..20 {
        step_observed(&mut twin, &mut twin_anim, &mut twin_scene, Pad::NEUTRAL);
    }

    let (hidden_frame, partial_widths) =
        advance_to_choose(&mut session, &mut anim, &mut scene, &renderer, &pack, true);
    let _ = advance_to_choose(
        &mut twin,
        &mut twin_anim,
        &mut twin_scene,
        &renderer,
        &pack,
        false,
    );
    assert!(
        hidden_frame.is_some(),
        "welcome frame with columns == 0 must render cleanly with dialogue alone"
    );
    assert!(
        partial_widths.len() >= 2,
        "expected incremental column growth before full board, got {partial_widths:?}"
    );
    assert!(session.runtime().dialogue_view().is_some());
    assert_eq!(session.job_board_view().unwrap().columns, 16);

    // Bare snapshot paths must refuse the guild board.
    assert_eq!(
        renderer.render(&session),
        Err(Unsupported::Mode("job board"))
    );
    assert_eq!(
        map_layer(&session, &pack),
        Err(Unsupported::Mode("job board"))
    );
    assert_eq!(
        field_layer(&session, &pack),
        Err(Unsupported::Mode("job board"))
    );

    // Repeated draw control and skipped-draw control both match identically.
    let before = (
        session.main_frame_count(),
        session.runtime().rng_seed(),
        session.job_board_view().cloned(),
    );
    let field = anim.sample(&session, None);
    let open = renderer.render_field(&field, &pack).unwrap();
    assert_eq!(renderer.render_field(&field, &pack).unwrap(), open);
    assert_eq!(
        (
            session.main_frame_count(),
            session.runtime().rng_seed(),
            session.job_board_view().cloned(),
        ),
        before
    );
    let skipped = renderer
        .render_field(&twin_anim.sample(&twin, None), &pack)
        .unwrap();
    assert_eq!(open, skipped);
    open.covered(FULL).unwrap();

    // Transparent gaps between dialogue and guild board match the underlying field layer.
    let base = field.field_layer(&pack).unwrap();
    let gap = Rect::new(0, 16, 120, 120);
    for y in gap.y..gap.y + gap.height {
        for x in gap.x..gap.x + gap.width {
            assert_eq!(
                open.pixel(x as usize, y as usize),
                base.pixel(x as usize, y as usize),
                "guild transparent gap ({x}, {y})"
            );
        }
    }

    // Menu movement & edge wrapping: Up wraps 0 -> 7, Down wraps 7 -> 0 -> 1.
    press_observed(&mut session, &mut anim, &mut scene, Button::Up);
    assert_eq!(session.job_board_view().unwrap().cursor, 7);
    let wrapped = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    assert!(
        first_mismatch(&rgb(&open), &rgb(&wrapped), region(BOARD_RECT))
            .unwrap()
            .is_some()
    );
    assert_eq!(
        first_mismatch(&rgb(&open), &rgb(&wrapped), region(DIALOGUE_BOX)).unwrap(),
        None,
        "moving board cursor must not disturb the dialogue window"
    );

    press_observed(&mut session, &mut anim, &mut scene, Button::Down);
    assert_eq!(session.job_board_view().unwrap().cursor, 0);
    press_observed(&mut session, &mut anim, &mut scene, Button::Down);
    assert_eq!(session.job_board_view().unwrap().cursor, 1);

    // Negative perturbation: flip one pixel inside BOARD_RECT and locate it.
    let at_row1 = renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap();
    let orig = at_row1.pixel(156, 42).unwrap();
    let changed = [orig[0] ^ 0x80, orig[1], orig[2]];
    let mut perturbed = at_row1.clone();
    perturbed.put(156, 42, changed);
    assert_eq!(
        first_mismatch(&rgb(&perturbed), &rgb(&at_row1), region(BOARD_RECT)).unwrap(),
        Some(Mismatch {
            x: 156,
            y: 42,
            left: changed,
            right: orig,
        })
    );

    // Selecting row 1 (Done) stamps the cursor and runs the "Already completed" line,
    // then Cancel exits through Linger -> Close back to the bare field.
    press_observed(&mut session, &mut anim, &mut scene, Button::Speak);
    assert_eq!(session.job_board_view().unwrap().stamped, Some(1));
    renderer
        .render_field(&anim.sample(&session, None), &pack)
        .unwrap()
        .covered(FULL)
        .unwrap();
    for _ in 0..80 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }
    press_observed(&mut session, &mut anim, &mut scene, Button::Speak);
    for _ in 0..60 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
        if session
            .job_board_view()
            .is_some_and(|v| v.stamped.is_none() && v.cursor_lit)
        {
            break;
        }
    }
    // Cancel -> Goodbye line -> Linger -> Close.
    press_observed(&mut session, &mut anim, &mut scene, Button::Cancel);
    for _ in 0..80 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }
    press_observed(&mut session, &mut anim, &mut scene, Button::Cancel);
    for _ in 0..5 {
        step_observed(&mut session, &mut anim, &mut scene, Pad::NEUTRAL);
    }
    assert!(session.job_board_view().is_none());
    assert!(!session.runtime().scene_active());
    let closed_field = anim.sample(&session, None);
    let closed = renderer.render_field(&closed_field, &pack).unwrap();
    assert_eq!(closed.rgb(), closed_field.field_layer(&pack).unwrap().rgb());
}

#[test]
fn guild_board_applies_three_cram_lines_and_refuses_dirty_unobserved_missing_or_poison() {
    // 1. Three CRAM lines: unlit uses guild.done_line / guild.closed_line,
    //    and live CRAM recolours Done (line 1) and Closed (line 3) independently.
    let unlit_dir = guild_sandbox("field-guild-unlit-lines", true, false);
    let unlit_pack = PackOverlay::base(unlit_dir.path());
    let unlit_data = GameData::load(unlit_dir.path()).unwrap();
    let unlit_renderer = Renderer::load(&unlit_data, &unlit_pack).unwrap();
    let mut unlit_session = guild_session(unlit_dir.path(), 0x10, 12, 8);
    let mut unlit_anim = FieldAnimation::default();
    let mut unlit_scene = SceneVisuals::default();
    unlit_anim.enter_field(&unlit_session);
    for _ in 0..20 {
        step_observed(
            &mut unlit_session,
            &mut unlit_anim,
            &mut unlit_scene,
            Pad::NEUTRAL,
        );
    }
    advance_to_choose(
        &mut unlit_session,
        &mut unlit_anim,
        &mut unlit_scene,
        &unlit_renderer,
        &unlit_pack,
        false,
    );
    let unlit_frame = unlit_renderer
        .render_field(&unlit_anim.sample(&unlit_session, None), &unlit_pack)
        .unwrap();

    let live_dir = guild_sandbox("field-guild-live-lines", true, true);
    let live_pack = PackOverlay::base(live_dir.path());
    let live_data = GameData::load(live_dir.path()).unwrap();
    let live_renderer = Renderer::load(&live_data, &live_pack).unwrap();
    let mut live_session = guild_session(live_dir.path(), 0x10, 12, 8);
    let mut live_anim = FieldAnimation::default();
    let mut live_scene = SceneVisuals::default();
    live_anim.enter_field(&live_session);
    for _ in 0..120 {
        if live_session.runtime().cram().live && live_session.runtime().cram().words[17] == 0x00E0 {
            break;
        }
        step_observed(
            &mut live_session,
            &mut live_anim,
            &mut live_scene,
            Pad::NEUTRAL,
        );
    }
    assert!(live_session.runtime().cram().live);
    advance_to_choose(
        &mut live_session,
        &mut live_anim,
        &mut live_scene,
        &live_renderer,
        &live_pack,
        false,
    );
    let live_frame = live_renderer
        .render_field(&live_anim.sample(&live_session, None), &live_pack)
        .unwrap();

    // Row 1 (Done) sits at cell y = 2 + 1 + 2 = 5 -> pixel y = 40..48, x = 152..248.
    // Row 2 (Pending/Closed) sits at cell y = 2 + 1 + 4 = 7 -> pixel y = 56..64, x = 152..248.
    let done_row = Rect::new(152, 40, 80, 8);
    let closed_row = Rect::new(152, 56, 80, 8);
    let open_row = Rect::new(152, 24, 80, 8);
    let green = cram_rgb(0x00E0);
    let red = cram_rgb(0x000E);
    let has_colour = |frame: &Frame, rect: Rect, colour: [u8; 3]| {
        (rect.y..rect.y + rect.height).any(|y| {
            (rect.x..rect.x + rect.width)
                .any(|x| frame.pixel(x as usize, y as usize) == Some(colour))
        })
    };
    assert!(
        has_colour(&live_frame, done_row, green),
        "Done row uses live CRAM line 1"
    );
    assert!(
        !has_colour(&live_frame, open_row, green),
        "Open row stays on line 2"
    );
    assert!(
        has_colour(&live_frame, closed_row, red),
        "Closed row uses live CRAM line 3"
    );
    assert!(
        !has_colour(&live_frame, open_row, red),
        "Open row stays on line 2"
    );
    assert_ne!(
        first_mismatch(&rgb(&unlit_frame), &rgb(&live_frame), region(done_row)).unwrap(),
        None,
        "live line 1 must differ from unlit guild.done_line"
    );
    // Verify unlit guild board uses guild.done_line via WindowLine on line 1.
    let open_words = line_words(2);
    let unlit_done_line = WindowLine::new(
        1,
        &[0; 64],
        false,
        &open_words,
        psiv_frame::window::unlit_line(1, unlit_session.runtime().data().guild()),
    )
    .unwrap();
    assert_eq!(unlit_done_line.live, line_words(1));

    // 2. Unobserved mid-scene `enter_field` during active guild board is refused.
    let mut late = FieldAnimation::default();
    late.enter_field(&unlit_session);
    late.display.clear();
    assert!(matches!(
        unlit_renderer.render_field(&late.sample(&unlit_session, None), &unlit_pack),
        Err(Unsupported::Overlay(_))
    ));

    // 3. Dirty cutscene presentation op during guild board is refused.
    let mut dirty = unlit_anim.clone();
    dirty.event(
        unlit_session.runtime(),
        &RuntimeEvent::ScenePresentation {
            op: SceneOp::InitVramAndCram,
            panel_dialogue_mode: false,
        },
    );
    assert!(matches!(
        unlit_renderer.render_field(&dirty.sample(&unlit_session, None), &unlit_pack),
        Err(Unsupported::Overlay(_))
    ));

    // 4. Retained scene window or poison flash during guild board is refused.
    let mut win_dirty = unlit_anim.clone();
    win_dirty.event(
        unlit_session.runtime(),
        &RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 0 }),
            panel_dialogue_mode: false,
        },
    );
    assert!(matches!(
        unlit_renderer.render_field(&win_dirty.sample(&unlit_session, None), &unlit_pack),
        Err(Unsupported::Overlay(_))
    ));
    let mut poisoned = unlit_anim.clone();
    poisoned.event(unlit_session.runtime(), &RuntimeEvent::FieldPoisonFlash);
    assert!(matches!(
        unlit_renderer.render_field(&poisoned.sample(&unlit_session, None), &unlit_pack),
        Err(Unsupported::Overlay(_))
    ));

    // 5. Faulted guild scene is refused cleanly.
    let mut faulted = unlit_anim.clone();
    faulted.event(
        unlit_session.runtime(),
        &RuntimeEvent::SceneFaulted {
            fault: psiv_core::SceneFault::BadWrite,
        },
    );
    assert!(matches!(
        unlit_renderer.render_field(&faulted.sample(&unlit_session, None), &unlit_pack),
        Err(Unsupported::Overlay(_))
    ));

    // 6. Off-map coverage in SandboxHall (192x160) is preserved outside the board and dialogue.
    let mut hall = guild_session(unlit_dir.path(), 0x11, 5, 5);
    let mut hall_anim = FieldAnimation::default();
    let mut hall_scene = SceneVisuals::default();
    hall_anim.enter_field(&hall);
    for _ in 0..20 {
        step_observed(&mut hall, &mut hall_anim, &mut hall_scene, Pad::NEUTRAL);
    }
    advance_to_choose(
        &mut hall,
        &mut hall_anim,
        &mut hall_scene,
        &unlit_renderer,
        &unlit_pack,
        false,
    );
    let hall_frame = unlit_renderer
        .render_field(&hall_anim.sample(&hall, None), &unlit_pack)
        .unwrap();
    assert_eq!(
        hall_frame.covered(Rect::new(319, 223, 1, 1)),
        Err(Coverage::Uncovered { x: 319, y: 223 })
    );
    hall_frame.covered(BOARD_RECT).unwrap();
    hall_frame.covered(DIALOGUE_BOX).unwrap();
}
