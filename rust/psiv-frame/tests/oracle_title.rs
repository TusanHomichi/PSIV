//! The full native title hold. This is the same time and reference as
//! certify's title pair. The software renderer reads only the mounted
//! pack and the ordinary session. No image is required in a source tree.

#[path = "support/pin.rs"]
mod pin;
use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, region_rmse};
use psiv_data::{GameData, PackOverlay};
use psiv_frame::{HEIGHT, Rect, WIDTH, software::Renderer};
use psiv_runtime::{Pad, Session, TitlePhase, TitleWindow};

const PNG: &str = "oracle/frames/title/frame_450.png";
const PNG_DIGEST: &str = "8cebd30d62a7b5b0c3ad634ec6efc5ab6ab62e088d6166835d447c843df18c10";
const RGB_DIGEST: &str = "5972cc0bceccbfb60e1823401e24e19cedfa01afb1104125bf668cc9620ee321";
const SCREEN: Region = Region {
    x: 0,
    y: 0,
    width: WIDTH,
    height: HEIGHT,
};

#[test]
fn the_settled_title_matches_every_pixel_of_the_pinned_frame() {
    let Some(pack) = psiv_testkit::runtime_pack("title/palette_cycle.json") else {
        return;
    };
    let Some(bytes) = pin::pinned(PNG, PNG_DIGEST) else {
        return;
    };
    let (reference, pin) = pin::verified(&bytes, 450, RGB_DIGEST);

    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &PackOverlay::base(&pack)).unwrap();
    let mut session = Session::start(data).power_on().unwrap();
    let capture = |session: &Session| {
        let frame = renderer.render(session).unwrap();
        frame
            .covered(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32))
            .unwrap();
        Rgb {
            width: WIDTH,
            height: HEIGHT,
            pixels: frame.rgb().to_vec(),
        }
    };
    for _ in 0..448 {
        session.frame(Pad::NEUTRAL);
    }
    // Last transfer tick, before the background and logo settle.
    assert_eq!(session.title().unwrap().ticks, 247);
    assert!(
        first_mismatch(&capture(&session), &reference, SCREEN)
            .unwrap()
            .is_some()
    );
    for _ in 448..480 {
        session.frame(Pad::NEUTRAL);
    }
    let view = session.title().unwrap();
    assert_eq!(
        (view.phase, view.window),
        (TitlePhase::Reveal, TitleWindow::None)
    );
    assert_eq!((view.ticks, view.elapsed), (279, 480));
    let mut rendered = capture(&session);
    assert_eq!(first_mismatch(&rendered, &reference, SCREEN).unwrap(), None);
    assert_eq!(region_rmse(&rendered, &reference, SCREEN).unwrap(), 0.0);
    rendered.verify_frame(450, &pin).unwrap();
    // Alter the final channel of the final pixel. A one-row or one-column
    // short comparison must not certify this screen.
    let x = WIDTH - 1;
    let y = HEIGHT - 1;
    let offset = (y * WIDTH + x) * 3;
    let right: [u8; 3] = rendered.pixels[offset..].try_into().unwrap();
    let mut left = right;
    left[2] ^= 1;
    rendered.pixels[offset..].copy_from_slice(&left);
    assert_eq!(
        first_mismatch(&rendered, &reference, SCREEN).unwrap(),
        Some(Mismatch { x, y, left, right })
    );
    assert!(region_rmse(&rendered, &reference, SCREEN).unwrap() > 0.0);
    assert!(rendered.verify_frame(450, &pin).is_err());
    eprintln!("full 320x224 title matched oracle frame 450 at session tick 480");
}
