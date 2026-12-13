//! The software frame's own contract, against the committed MIT sandbox pack,
//! so it runs wherever the workspace builds (no ROM, no oracle frame):
//!
//! - drawing reads the session and changes nothing: a frame drawn twice is the
//!   same frame, and a session drawn every frame plays on exactly as one never
//!   drawn;
//! - a skipped draw loses nothing: the frame drawn after it is the one an
//!   every-frame draw gives;
//! - the comparison names the first pixel that differs, and refuses pixels the
//!   slice did not draw;
//! - a screen the slice does not draw is refused, not drawn blank.

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, region_rmse};
use psiv_data::{GameData, PackOverlay};
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{Coverage, Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Button, Pad, Session};

/// SandboxTown's Guide stands at (12, 6); the party talks to them from below.
const GUIDE_FROM: (u16, u16) = (12, 7);

fn sandbox() -> (GameData, Renderer) {
    let pack = psiv_testkit::sandbox_pack();
    let data = GameData::load(&pack).expect("the sandbox pack loads");
    let renderer = Renderer::load(&data, &PackOverlay::base(&pack)).expect("the art loads");
    (data, renderer)
}

fn pulse(session: &mut Session, button: Button, hold: usize, release: usize) {
    for _ in 0..hold {
        session.frame(Pad::NEUTRAL.with(button));
    }
    for _ in 0..release {
        session.frame(Pad::NEUTRAL);
    }
}

/// A session on the sandbox field, the Guide's window just opened.
fn talking(data: GameData) -> Session {
    let mut session = Session::start(data)
        .field()
        .expect("the sandbox field boots");
    for _ in 0..600 {
        let cell = session.runtime().state().cell();
        let button = match (cell.x, cell.y) {
            (x, _) if x < GUIDE_FROM.0 => Button::Right,
            (x, _) if x > GUIDE_FROM.0 => Button::Left,
            (_, y) if y < GUIDE_FROM.1 => Button::Down,
            (_, y) if y > GUIDE_FROM.1 => Button::Up,
            _ => break,
        };
        session.frame(Pad::NEUTRAL.with(button));
    }
    pulse(&mut session, Button::Up, 2, 2);
    pulse(&mut session, Button::Speak, 2, 0);
    assert!(session.runtime().dialogue_open(), "the Guide talks");
    session
}

/// Runs neutral frames until the page is typed.
fn typed(session: &mut Session) {
    for _ in 0..600 {
        let view = session
            .runtime()
            .dialogue_view()
            .expect("the window stays up");
        if view.revealed >= view.total && view.open_cells >= 34 {
            return;
        }
        session.frame(Pad::NEUTRAL);
    }
    panic!("the page never finished typing");
}

/// What a draw could disturb: the clock, the RNG, the palette and the window.
fn observed(session: &Session) -> impl PartialEq + std::fmt::Debug + use<> {
    let runtime = session.runtime();
    let view = runtime
        .dialogue_view()
        .map(|view| (view.revealed, view.total, view.open_cells, view.dismissable));
    (
        session.main_frame_count(),
        runtime.rng_seed(),
        runtime.cram().clone(),
        view,
    )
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

/// The message box in the sandbox pack: `text_window.rect`.
const WINDOW: Rect = Rect::new(24, 160, 272, 48);

#[test]
fn drawing_twice_changes_neither_the_frame_nor_the_session() {
    let (data, renderer) = sandbox();
    let mut drawn = talking(data.clone());
    let mut undrawn = talking(data);
    for _ in 0..90 {
        let before = observed(&drawn);
        let first = renderer.render(&drawn).expect("the field window draws");
        let second = renderer.render(&drawn).expect("the field window draws");
        assert_eq!(first, second, "the same session, the same frame");
        assert_eq!(observed(&drawn), before, "a draw leaves the session alone");
        drawn.frame(Pad::NEUTRAL);
        undrawn.frame(Pad::NEUTRAL);
        assert_eq!(observed(&drawn), observed(&undrawn));
    }
}

#[test]
fn a_skipped_draw_loses_nothing() {
    let (data, renderer) = sandbox();
    let mut every = talking(data.clone());
    let mut skipping = talking(data);
    let mut last = None;
    for frame in 0..60 {
        last = Some(renderer.render(&every).expect("the field window draws"));
        if frame % 7 == 0 {
            // Only now and then, and never on the last frame before the check.
            renderer.render(&skipping).expect("the field window draws");
        }
        every.frame(Pad::NEUTRAL);
        skipping.frame(Pad::NEUTRAL);
    }
    let after_every = renderer.render(&every).expect("draws");
    let after_skips = renderer.render(&skipping).expect("draws");
    assert_eq!(after_every, after_skips);
    assert_ne!(last, None);
}

#[test]
fn a_perturbed_pixel_is_the_first_mismatch() {
    let (data, renderer) = sandbox();
    let mut session = talking(data);
    typed(&mut session);
    let frame = renderer.render(&session).expect("the field window draws");
    frame
        .covered(WINDOW)
        .expect("the slice draws the whole box");
    let reference = rgb(&frame);
    assert_eq!(
        first_mismatch(&reference, &reference, region(WINDOW)).unwrap(),
        None
    );

    let (x, y) = (WINDOW.x + 100, WINDOW.y + 20);
    let original = frame.pixel(x as usize, y as usize).expect("inside");
    let changed = [original[0] ^ 0x80, original[1], original[2]];
    let mut perturbed = frame.clone();
    perturbed.put(x, y, changed);
    let mismatch = first_mismatch(&rgb(&perturbed), &reference, region(WINDOW)).unwrap();
    assert_eq!(
        mismatch,
        Some(Mismatch {
            x: x as usize,
            y: y as usize,
            left: changed,
            right: original,
        })
    );
    assert!(region_rmse(&rgb(&perturbed), &reference, region(WINDOW)).unwrap() > 0.0);
}

#[test]
fn a_perturbed_input_moves_the_first_mismatch_to_what_it_draws() {
    let (data, renderer) = sandbox();
    let mut session = talking(data);
    let mut seen = None;
    // Step until the window has typed a few glyphs, then compare the frame
    // of one more glyph against it: the first difference is that glyph's
    // cell, on the first text row.
    for _ in 0..600 {
        let view = session
            .runtime()
            .dialogue_view()
            .expect("the window stays up");
        if view.open_cells >= 34 && view.revealed >= 3 {
            let shorter = renderer.render(&session).expect("draws");
            let revealed = view.revealed;
            while session
                .runtime()
                .dialogue_view()
                .is_some_and(|view| view.revealed == revealed)
            {
                session.frame(Pad::NEUTRAL);
            }
            let longer = renderer.render(&session).expect("draws");
            seen = Some((revealed, shorter, longer));
            break;
        }
        session.frame(Pad::NEUTRAL);
    }
    let (revealed, shorter, longer) = seen.expect("the page types");
    let mismatch = first_mismatch(&rgb(&longer), &rgb(&shorter), region(WINDOW))
        .unwrap()
        .expect("one more glyph differs");
    // `TextBufferToPlane`: 8x16 glyphs from one cell inside the box. The
    // sandbox's first line is longer than the glyphs typed so far.
    let cell_x = WINDOW.x as usize + 8 + revealed * 8;
    let cell_y = WINDOW.y as usize + 8;
    assert!(
        (cell_x..cell_x + 8).contains(&mismatch.x) && (cell_y..cell_y + 16).contains(&mismatch.y),
        "{mismatch} is not in glyph {revealed}'s cell at ({cell_x}, {cell_y})"
    );
}

#[test]
fn pixels_the_slice_does_not_draw_are_refused() {
    let (data, renderer) = sandbox();
    let mut session = talking(data);
    typed(&mut session);
    let frame = renderer.render(&session).expect("the field window draws");
    assert_eq!(
        frame.covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32)),
        Err(Coverage::Uncovered { x: 0, y: 0 }),
        "the field is not this slice's"
    );
    assert_eq!(
        frame.covered(Rect::new(WINDOW.x, WINDOW.y - 1, 8, 2)),
        Err(Coverage::Uncovered {
            x: WINDOW.x as usize,
            y: WINDOW.y as usize - 1,
        })
    );
    assert!(matches!(
        frame.covered(Rect::new(312, 216, 16, 16)),
        Err(Coverage::Outside(_))
    ));
    let field = Session::start(GameData::load(&psiv_testkit::sandbox_pack()).unwrap())
        .field()
        .expect("boots");
    let empty = renderer.render(&field).expect("a bare field draws nothing");
    assert!(empty.covered(WINDOW).is_err(), "no window, nothing drawn");
}

#[test]
fn an_unlit_window_draws_the_art_s_own_colours() {
    let (data, renderer) = sandbox();
    let set = data.dialogue().expect("a dialogue set");
    let mut session = talking(data);
    typed(&mut session);
    assert!(
        !session.runtime().cram().live,
        "the sandbox map has no live palette"
    );
    let frame = renderer.render(&session).expect("the field window draws");
    let fill = set.window.palette.colors[usize::from(set.window.palette.fill_index)];
    // The first text row's last column: right of the sandbox page's text and
    // above the scroll arrow's cell.
    let at = (WINDOW.x as usize + 260, WINDOW.y as usize + 12);
    assert_eq!(frame.pixel(at.0, at.1), Some(fill));
}

#[test]
fn a_screen_the_slice_does_not_draw_is_refused() {
    let (data, renderer) = sandbox();
    let mut session = Session::start(data).field().expect("boots");
    assert!(session.open_camp_menu(), "the camp opens on the field");
    assert_eq!(
        renderer.render(&session),
        Err(Unsupported::Mode("camp")),
        "the camp's windows are not this slice's"
    );
}

#[test]
fn the_client_plane_and_the_indexed_verifier_agree_through_reveal() {
    use psiv_frame::{dialogue::DialoguePlane, surface::Sheet};
    let (data, renderer) = sandbox();
    let pack_dir = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&pack_dir);
    let load = |path: &str| Some(Sheet::read_indexed(&pack, path).unwrap());
    let mut plane = DialoguePlane::load(&data.dialogue().unwrap(), load).unwrap();
    let mut session = talking(data);
    let mut widths = std::collections::BTreeSet::new();
    let mut reveals = std::collections::BTreeSet::new();
    for _ in 0..600 {
        let view = session.runtime().dialogue_view().unwrap();
        if let Some(id) = view.portrait {
            plane.cache_portrait(id, load).unwrap();
        }
        widths.insert(view.open_cells);
        reveals.insert(view.revealed);
        let before = observed(&session);
        let (surface, missing) = plane.draw(&view).unwrap();
        assert!(missing.is_empty());
        let shown = surface.layer();
        let indexed = renderer.render(&session).unwrap();
        assert_eq!(observed(&session), before);
        assert!(
            shown.rgb() == indexed.rgb(),
            "open {} revealed {}",
            view.open_cells,
            view.revealed
        );
        // Pixels without coverage can look identical to black ink.
        for (i, rgba) in surface.rgba().as_chunks::<4>().0.iter().enumerate() {
            let at = Rect::new((i % WIDTH) as i32, (i / WIDTH) as i32, 1, 1);
            assert_eq!(rgba[3] == 255, indexed.covered(at).is_ok(), "{at}");
        }
        if view.open_cells >= 34 && view.revealed == view.total {
            break;
        }
        session.frame(Pad::NEUTRAL);
    }
    assert!(widths.len() > 1 && widths.contains(&34));
    assert!(reveals.len() > 1);
    let view = session.runtime().dialogue_view().unwrap();
    assert_eq!(view.revealed, view.total);
}

use psiv_frame::{animation::FieldAnimation, scene::SceneVisuals};
use psiv_runtime::RuntimeEvent;

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

#[test]
fn the_wipe_and_sprite_clock_ignore_skipped_and_repeated_draws() {
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let (data, renderer) = sandbox();
    let mut session = Session::start(data).field().unwrap();
    let mut history = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let field = history.enter_field(&session);
    let first = renderer.render_field(&field, &pack).unwrap();
    assert!(first.rgb().iter().all(|v| *v == 0));
    first.covered(FULL).unwrap();
    assert!(
        field
            .field_layer(&pack)
            .unwrap()
            .rgb()
            .iter()
            .any(|v| *v != 0)
    );
    let mut skipped = history.clone();
    let mut other_scene = SceneVisuals::default();
    for tick in 1..=20 {
        let activity = Some(session.activity());
        history.begin_tick(&mut scene, activity);
        skipped.begin_tick(&mut other_scene, activity);
        let frame = session.frame(Pad::NEUTRAL);
        let current = history.observe(&session, &frame).unwrap();
        let other = skipped.observe(&session, &frame).unwrap();
        let before = observed(&session);
        let drawn = renderer.render_field(&current, &pack).unwrap();
        assert_eq!(renderer.render_field(&current, &pack).unwrap(), drawn);
        if matches!(tick, 4 | 8 | 20) {
            assert_eq!(renderer.render_field(&other, &pack).unwrap(), drawn);
        }
        let base = current.field_layer(&pack).unwrap();
        assert_eq!(observed(&session), before);
        assert_eq!(history, skipped);
        let border_x = 20 * (8 - tick.min(8));
        let border_y = 14 * (8 - tick.min(8));
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let opening = (border_x..WIDTH - border_x).contains(&x)
                    && (border_y..HEIGHT - border_y).contains(&y);
                let pixel = if opening {
                    base.pixel(x, y)
                } else {
                    Some([0; 3])
                };
                assert_eq!(drawn.pixel(x, y), pixel, "step {tick} at ({x},{y})");
            }
        }
        assert_eq!(history.display.transition().is_some(), tick < 18);
    }
}

#[test]
fn a_black_field_still_shows_its_window_and_a_poison_flash_lasts_one_step() {
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let (data, renderer) = sandbox();
    let mut session = talking(data);
    typed(&mut session);
    let mut history = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let black = renderer
        .render_field(&history.enter_field(&session), &pack)
        .unwrap();
    let window = renderer.render(&session).unwrap();
    window.covered(WINDOW).unwrap();
    black.covered(FULL).unwrap();
    assert_eq!(window.rgb(), black.rgb());
    assert!(black.rgb().iter().any(|v| *v != 0));
    history.event(session.runtime(), &RuntimeEvent::FieldPoisonFlash);
    assert!(matches!(
        renderer.render_field(&history.sample(&session, None), &pack),
        Err(Unsupported::Overlay(_))
    ));
    let mut session = Session::start(GameData::load(&path).unwrap())
        .field()
        .unwrap();
    history.begin_tick(&mut scene, Some(session.activity()));
    history.enter_field(&session);
    history.event(session.runtime(), &RuntimeEvent::FieldPoisonFlash);
    let field = history.sample(&session, None);
    let flash = renderer.render_field(&field, &pack).unwrap();
    assert!(
        flash
            .rgb()
            .as_chunks::<3>()
            .0
            .iter()
            .all(|p| *p == [255, 0, 0])
    );
    assert_eq!(renderer.render_field(&field, &pack).unwrap(), flash);
    flash.covered(FULL).unwrap();
    history.begin_tick(&mut scene, Some(session.activity()));
    let step = session.frame(Pad::NEUTRAL);
    let next = history.observe(&session, &step).unwrap();
    assert_eq!(
        renderer.render_field(&next, &pack).unwrap().pixel(0, 0),
        Some([0; 3])
    );
    assert!(!history.display.poison_flash());
}

fn presentation(op: psiv_core::SceneOp) -> RuntimeEvent {
    RuntimeEvent::ScenePresentation {
        op,
        panel_dialogue_mode: false,
    }
}

#[test]
fn a_field_refresh_does_not_make_retained_scene_art_disappear() {
    use psiv_core::{PresentationOp, SceneOp};
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let (data, renderer) = sandbox();
    let session = Session::start(data).field().unwrap();
    let mut history = FieldAnimation::default();
    history.enter_field(&session);
    history.display.clear();
    let draw = |history: &mut FieldAnimation| {
        renderer.render_field(&history.sample(&session, None), &pack)
    };
    let event =
        |history: &mut FieldAnimation, op| history.event(session.runtime(), &presentation(op));
    let window = |op| SceneOp::Presentation(op);
    draw(&mut history).unwrap();
    event(
        &mut history,
        window(PresentationOp::WindowCreate { render_mode: 0 }),
    );
    history.event(session.runtime(), &RuntimeEvent::SceneEnded);
    history.event(session.runtime(), &RuntimeEvent::MapRefreshed);
    assert!(matches!(draw(&mut history), Err(Unsupported::Overlay(_))));
    event(
        &mut history,
        window(PresentationOp::WindowDestroy { render_mode: 0 }),
    );
    draw(&mut history).unwrap();
}

#[test]
fn teleport_reload_replaces_the_departing_cover_without_restarting_on_hot_reload() {
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let (data, renderer) = sandbox();
    let session = Session::start(data).field().unwrap();
    let mut history = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    history.enter_field(&session);
    history.event(session.runtime(), &RuntimeEvent::TeleportFadeOut);
    let sample = |history: &mut FieldAnimation, level: u16| {
        let observed = history.sample(&session, None);
        let raw = observed.field_layer(&pack).unwrap();
        let drawn = renderer.render_field(&observed, &pack).unwrap();
        let expected = raw
            .rgb()
            .iter()
            .map(|&v| ((u16::from(v) * (7 - level) + 3) / 7) as u8)
            .collect::<Vec<_>>();
        assert_eq!(drawn.rgb(), expected);
    };
    sample(&mut history, 0);
    for expected in [1, 1, 2, 2, 3] {
        history.begin_tick(&mut scene, Some(session.activity()));
        if expected == 2 {
            history.reload_field(&session);
        }
        sample(&mut history, expected);
    }
    history.event(
        session.runtime(),
        &RuntimeEvent::Teleported { reload_frames: 17 },
    );
    sample(&mut history, 7);
    for level in [7, 7, 7, 6, 6, 5, 5, 4, 4, 3, 3, 2, 2, 1, 1, 0, 0] {
        history.begin_tick(&mut scene, Some(session.activity()));
        sample(&mut history, level);
    }
    assert!(history.display.transition().is_none());
}

#[test]
fn walking_through_the_town_door_advances_the_cover_on_the_map_change() {
    // At 60 Hz this opens the exact door hit by the held Up action in
    // the client. The hall is smaller than the screen (12 by 10 cells).
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let (data, renderer) = sandbox();
    let mut session = Session::start(data).field().unwrap();
    let mut scene = SceneVisuals::default();
    let mut animation = FieldAnimation::default();
    animation.enter_field(&session);
    for step in 1..=151 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let pad = if (20..=59).contains(&step) {
            Pad::new(Button::Up)
        } else {
            Pad::NEUTRAL
        };
        let result = session.frame(pad);
        let field = animation.observe(&session, &result).unwrap();
        assert_eq!(
            session.runtime().map_id().0,
            if step < 59 { 0x10 } else { 0x11 }
        );
        let image = renderer.render_field(&field, &pack).unwrap();
        let hidden = (72..=126).contains(&step);
        image.covered(Rect::new(0, 0, 192, 160)).unwrap();
        assert_eq!(
            image.covered(FULL).is_ok(),
            step < 59 || hidden,
            "step {step}"
        );
        assert_eq!(image.rgb().iter().all(|v| *v == 0), hidden, "step {step}");
        let k = match step {
            60..=71 => (step - 59u16).div_ceil(2),
            72..=126 => 7,
            127..=138 => 7 - (step - 126).div_ceil(2),
            _ => 0,
        };
        let raw = field.field_layer(&pack).unwrap();
        // The separate wipe test checks the shape of the first eight
        // frames. Begin the walk comparison on the first unobscured one.
        if step >= 8 {
            for (byte, pixel) in raw.rgb().iter().zip(image.rgb()) {
                assert_eq!(
                    u16::from(*pixel),
                    (u16::from(*byte) * (7 - k) + 3) / 7,
                    "step {step}"
                );
            }
        }
        assert_eq!(
            animation.display.transition().is_some(),
            step < 18 || (59..139).contains(&step)
        );
    }
}
