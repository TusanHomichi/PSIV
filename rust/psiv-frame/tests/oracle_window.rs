//! The first independent software frame check (#886): the field frame of
//! certify's `retained-window-page` pair, drawn from the native runtime's
//! state and the pack's art, against the hash-pinned oracle frame.
//!
//! Nothing here reads a Godot capture or takes pixels from the oracle frame
//! as input: the session is the same `$7D` fixture the pair's native capture
//! runs, driven headless through the same retail pace, and the frame is drawn
//! by `psiv_frame::software`. The oracle frame is only compared against.
//!
//! The pair (`tools/certify.py`, `retained-window-page`, TAPE_45) certifies
//! the window's box at tick 511 against oracle frame 7797; the portrait is
//! certified by `retained-portrait-press` over frame 7800, whose bytes are
//! frame 7797's (the same SHA-256). Both regions are compared here. The rest
//! of the frame is the field and its sprites, which this slice does not draw:
//! the software frame leaves them uncovered, and the check refuses them.
//!
//! The ROM-derived pack and the oracle frame are local inputs; without them the
//! check skips, and with an oracle frame whose bytes are not the pinned ones
//! it fails.

use kit_oracle::FrameReceipt;
use psiv_compare::{Region, Rgb, first_mismatch, read_rgb, region_rmse};
use psiv_core::StepFrames;
use psiv_data::{GameData, PackOverlay};
use psiv_frame::software::Renderer;
use psiv_frame::{Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{RetailPace, Session, scene_fixture};

/// `Event_FractOozeFound`, the pair's `PSIV_DEBUG_EVENT`.
const EVENT: u16 = 0x7D;
/// The shell starts a debug event at tick 30 (`PSIV_DEBUG_EVENT_FRAME`'s
/// default, `psiv-godot/src/debug.rs`).
const EVENT_TICK: u32 = 30;
/// The pair's clone tick.
const SHOT_TICK: u32 = 511;
/// `main_frame_count` in certify's state dump for the pair at `SHOT_TICK`
/// (`retained-window-page-state.json`): the headless session must stand on
/// the frame the native capture shows.
const NATIVE_MAIN_FRAME_COUNT: u16 = 502;
/// The pair's oracle frame and its certified SHA-256.
const ORACLE_FRAME: &str = "build/certify/oracle/retained-window-page/frame_7797.png";
const ORACLE_SHA256: &str = "00cd233b13851317267de94df08a237203ca1a6706622ce951b98a911aa8793c";
/// `retained-window-page`'s region: the message box.
const WINDOW: Rect = Rect::new(24, 160, 272, 48);
/// `retained-portrait-press`'s region: the portrait.
const PORTRAIT: Rect = Rect::new(40, 104, 48, 48);

/// The session the native capture shows at `SHOT_TICK`.
///
/// Each shell tick (`psiv-godot/src/lib.rs`, `physics_process`) runs the
/// debug hooks first — the event starts at `EVENT_TICK`, and the shot is taken
/// there, of the picture drawn after the previous tick — and then one session
/// frame. So the shot at tick `t` shows the session after `t - 1` frames, the
/// event started before the `EVENT_TICK`th. The pace is the retail pace
/// certify's `SCENE` environment selects (autoclose off, Speak after the
/// four-frame hold), with no other input.
fn session_at_shot(data: GameData) -> Session {
    let mut session = scene_fixture(data, EVENT, StepFrames::default())
        .expect("the $7D fixture exists")
        .expect("the $7D fixture builds");
    let mut pace = RetailPace::default();
    for tick in 1..SHOT_TICK {
        if tick == EVENT_TICK {
            assert!(session.debug_start_event(EVENT), "the event starts");
        }
        pace.field_frame(&mut session);
    }
    session
}

fn region(rect: Rect) -> Region {
    let at = |value: i32| usize::try_from(value).expect("a region inside the frame");
    Region {
        x: at(rect.x),
        y: at(rect.y),
        width: at(rect.width),
        height: at(rect.height),
    }
}

fn rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

/// An absent capture is normal in a source-only checkout. Any other read
/// failure means we could not verify the evidence.
fn read_capture(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[test]
fn a_read_error_is_not_a_missing_capture() {
    let dir = psiv_testkit::scratch_dir("frame-evidence");
    assert!(read_capture(&dir).is_err());
    assert!(read_capture(&dir.join("absent.png")).unwrap().is_none());
}

/// The pinned oracle frame, or `None` (a skip) when this checkout has none.
fn oracle() -> Option<Rgb> {
    let path = psiv_testkit::repo_root().join(ORACLE_FRAME);
    let Some(bytes) =
        read_capture(&path).unwrap_or_else(|error| panic!("cannot read {ORACLE_FRAME}: {error}"))
    else {
        eprintln!("oracle frame {ORACLE_FRAME} not present; skipping");
        return None;
    };
    let digest = kit_oracle::sha256(&bytes);
    assert_eq!(
        digest, ORACLE_SHA256,
        "{ORACLE_FRAME} is not the certified frame"
    );
    let oracle = read_rgb(&bytes).expect("the oracle frame decodes");
    let pin = FrameReceipt::from_digest(
        7797,
        WIDTH,
        HEIGHT,
        "e50a302f0e00c16417432258de66a46b277a22ab2b08fca77cb0f0bbb038ef81".into(),
    )
    .unwrap();
    oracle
        .verify_frame(7797, &pin)
        .expect("the full RGB frame matches");
    Some(oracle)
}

#[test]
fn the_software_window_matches_the_oracle_frame() {
    let Some(pack) = psiv_testkit::runtime_pack("dialogue/trees.json") else {
        return;
    };
    let Some(oracle) = oracle() else {
        return;
    };
    let data = GameData::load(&pack).expect("the pack loads");
    let renderer = Renderer::load(&data, &PackOverlay::base(&pack)).expect("the art loads");
    let overlay = PackOverlay::base(&pack);
    let load = |path: &str| Some(psiv_frame::surface::Sheet::read_indexed(&overlay, path).unwrap());
    let mut plane =
        psiv_frame::dialogue::DialoguePlane::load(&data.dialogue().unwrap(), load).unwrap();
    let session = session_at_shot(data);
    assert_eq!(session.main_frame_count(), NATIVE_MAIN_FRAME_COUNT);
    let frame = renderer
        .render(&session)
        .expect("the slice draws this frame");
    // The part the shell uploads, before the live window material.
    // These two regions use the baked colours at this particular hold.
    let view = session.runtime().dialogue_view().unwrap();
    plane.cache_portrait(view.portrait.unwrap(), load).unwrap();
    let (shown, missing) = plane.draw(&view).unwrap();
    assert!(missing.is_empty());
    let layer = shown.layer();
    let mounted = Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: layer.rgb().to_vec(),
    };
    let software = rgb(&frame);
    for (name, rect) in [("window", WINDOW), ("portrait", PORTRAIT)] {
        frame
            .covered(rect)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        layer.covered(rect).expect("opaque upload");
        assert_eq!(
            first_mismatch(&mounted, &oracle, region(rect)).unwrap(),
            None,
            "{name} upload"
        );
        let mismatch = first_mismatch(&software, &oracle, region(rect)).expect("comparable");
        let error = region_rmse(&software, &oracle, region(rect)).expect("comparable");
        assert_eq!(
            mismatch,
            None,
            "{name} region {rect}: rmse={error:.6}, {}",
            mismatch.map_or_else(String::new, |m| m.to_string())
        );
        assert_eq!(error, 0.0, "{name} region {rect}");
    }
    // The field around the window is not this slice's to draw.
    assert!(
        frame
            .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
            .is_err()
    );

    // The same comparison fails on a perturbed frame, at the pixel perturbed:
    // one inside the box's frame, then one inside the portrait.
    for (x, y) in [
        (WINDOW.x + 3, WINDOW.y + 1),
        (PORTRAIT.x + 20, PORTRAIT.y + 30),
    ] {
        let colour = frame.pixel(x as usize, y as usize).expect("inside");
        let flipped = colour.map(|channel| channel ^ 0x40);
        let mut perturbed = frame.clone();
        perturbed.put(x, y, flipped);
        let rect = if y >= WINDOW.y { WINDOW } else { PORTRAIT };
        let mismatch = first_mismatch(&rgb(&perturbed), &oracle, region(rect))
            .expect("comparable")
            .expect("the perturbed pixel differs");
        assert_eq!((mismatch.x, mismatch.y), (x as usize, y as usize));
        assert_eq!((mismatch.left, mismatch.right), (flipped, colour));
        assert!(region_rmse(&rgb(&perturbed), &oracle, region(rect)).expect("comparable") > 0.0);
    }
    eprintln!("software window and portrait matched oracle frame 7797 exactly");
}
