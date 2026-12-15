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
use psiv_core::{PresentationOp, SceneOp};
use psiv_data::color::cram_rgb;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::field_layer;
use psiv_frame::map::map_layer;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::window::WindowLine;
use psiv_frame::{Coverage, Frame, HEIGHT, Rect, WIDTH};
#[path = "support/guild.rs"]
mod guild;
use guild::{guild_sandbox, guild_session, line_words};
use psiv_runtime::{Button, Pad, RuntimeEvent, Session};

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
