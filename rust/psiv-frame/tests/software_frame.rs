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
