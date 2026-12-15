//! Independent opening-crawl oracle checks (`opening-p1` and `opening-p2`)
//! composing `OpeningPlane` (`z = 550`) and `TextPlaneRenderer` (`z = 560`)
//! directly from `PresentationState`, `Session` and `PackOverlay`, without
//! Godot or a display (#886).
//!
//! Skips cleanly when the local ROM-derived pack or pinned oracle frames are
//! absent; fails if a present oracle file does not match its pinned SHA-256.

#[expect(
    dead_code,
    reason = "pin.rs also provides verified() for RGB24-pinned oracle tests"
)]
#[path = "support/pin.rs"]
mod pin;

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, read_rgb, region_rmse};
use psiv_data::panel_manifest::PanelManifest;
use psiv_data::{GameData, PRESENTATION_FILE, PackOverlay};
use psiv_frame::presenter::PresentationState;
use psiv_frame::scene::planes::{OPENING_BACKGROUND_PATH, OpeningPlane, PlaneStatus};
use psiv_frame::surface::Surface;
use psiv_frame::text_plane::TextPlaneRenderer;
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_runtime::{Pad, RetailPace, Session};

const P1_TICK: u32 = 3550;
const P1_PNG: &str = "oracle/frames/opening/frame_4000.png";
const P1_SHA256: &str = "4df2ef0f63697bdb0cb7be6bd80c6e23a6ac91942e150b0763ea0d865b890455";

const P2_TICK: u32 = 4550;
const P2_PNG: &str = "oracle/frames/opening/frame_5200.png";
const P2_SHA256: &str = "d80b93dbd866e990b611ee358380622531d007d9b9b3873d58318225182e2b74";

const FULL_RECT: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const SCREEN: Region = Region {
    x: 0,
    y: 0,
    width: WIDTH,
    height: HEIGHT,
};

fn surface_rgb(surface: &Surface) -> Rgb {
    let layer = surface.layer();
    layer
        .covered(FULL_RECT)
        .expect("opening frame is 100% opaque");
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: layer.rgb().to_vec(),
    }
}

fn compose_opening_and_text(
    presenter: &PresentationState,
    opening: &mut OpeningPlane,
    text: &mut TextPlaneRenderer,
    overlay: &PackOverlay,
) -> (Rgb, Rgb) {
    opening.reconcile_visible(presenter.opening_visible());
    let mut surface = Surface::default();
    assert!(
        opening
            .paint(Some(presenter.cram()), &mut surface, overlay)
            .unwrap(),
        "opening stage must be visible"
    );
    let opening_only = surface_rgb(&surface);
    assert!(
        text.paint_over(
            presenter.text_plane(),
            presenter.flight_caption(),
            Some(presenter.cram()),
            &mut surface,
            overlay,
        )
        .unwrap(),
        "opening crawl text must draw over the stage"
    );
    (surface_rgb(&surface), opening_only)
}

fn assert_cached_text(
    presenter: &PresentationState,
    text: &mut TextPlaneRenderer,
    overlay: &PackOverlay,
    page: &str,
) {
    let plane = presenter.text_plane();
    let caption = presenter.flight_caption();
    let cram = Some(presenter.cram());
    let mut expected = Surface::default();
    assert!(
        text.paint(plane, caption, cram, &mut expected, overlay)
            .unwrap()
    );
    for repaint in [true, false] {
        let PlaneStatus::Ready { changed, surface } =
            text.sync(plane, caption, cram, overlay).unwrap()
        else {
            panic!("expected ready text plane at {page}");
        };
        assert_eq!(changed, repaint, "unexpected text cache state at {page}");
        assert!(
            surface.rgba() == expected.rgba(),
            "cached text pixels differ from direct painting at {page} (repaint={repaint})"
        );
    }
}

#[test]
fn opening_crawl_pages_match_pinned_oracle_frames() {
    let Some(pack) = psiv_testkit::runtime_pack(PRESENTATION_FILE) else {
        return;
    };
    let Some(p1_bytes) = pin::pinned(P1_PNG, P1_SHA256) else {
        return;
    };
    let Some(p2_bytes) = pin::pinned(P2_PNG, P2_SHA256) else {
        return;
    };
    let oracle_p1 = read_rgb(&p1_bytes).expect("opening-p1 oracle decodes");
    let oracle_p2 = read_rgb(&p2_bytes).expect("opening-p2 oracle decodes");

    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let mut session = Session::start(data)
        .with_title_autostart(true)
        .power_on()
        .unwrap();

    let mut presenter = PresentationState::default();
    assert!(presenter.configure_manifest(&overlay).is_empty());
    let _ = presenter.enter_field(&session);

    let mut opening = OpeningPlane::default();
    if let Ok(manifest) = overlay.read_json_data::<PanelManifest>(PRESENTATION_FILE)
        && let Some(bg) = manifest.opening_background
    {
        opening.set_screen_y(bg.screen_y);
    }
    opening.load_background(OPENING_BACKGROUND_PATH.to_owned());

    let mut text = TextPlaneRenderer::default();
    text.configure(session.runtime().dialogue_pack().clone());

    let mut pace = RetailPace::default();
    let mut pre_ramp_p1: Option<Rgb> = None;
    let mut rendered_p1: Option<(Rgb, Rgb)> = None;

    for tick in 1..P2_TICK {
        let token = presenter.begin_tick(Some(session.activity()));
        let frame = if session.title().is_some() {
            session.frame(Pad::NEUTRAL)
        } else {
            pace.field_frame(&mut session)
        };
        presenter.observe_frame(token, &session, frame, &overlay);

        if pre_ramp_p1.is_none()
            && presenter.opening_visible()
            && presenter.text_plane().is_visible()
            && presenter.text_plane().colour() != [1.0; 3]
        {
            pre_ramp_p1 =
                Some(compose_opening_and_text(&presenter, &mut opening, &mut text, &overlay).0);
        }
        if tick == P1_TICK - 1 {
            rendered_p1 = Some(compose_opening_and_text(
                &presenter,
                &mut opening,
                &mut text,
                &overlay,
            ));
            assert_cached_text(&presenter, &mut text, &overlay, "opening-p1");
        }
    }

    let (mut p1, p1_without_text) = rendered_p1.expect("reached opening-p1");
    let (p2, p2_without_text) =
        compose_opening_and_text(&presenter, &mut opening, &mut text, &overlay);
    assert_cached_text(&presenter, &mut text, &overlay, "opening-p2");
    let pre_ramp = pre_ramp_p1.expect("observed pre-ramp opening crawl frame");

    assert_eq!(first_mismatch(&p1, &oracle_p1, SCREEN).unwrap(), None);
    assert_eq!(region_rmse(&p1, &oracle_p1, SCREEN).unwrap(), 0.0);
    assert_eq!(first_mismatch(&p2, &oracle_p2, SCREEN).unwrap(), None);
    assert_eq!(region_rmse(&p2, &oracle_p2, SCREEN).unwrap(), 0.0);

    // Negative controls: missing text layer (or reversed z-order under opaque opening),
    // pre-ramp fade colour, wrong page, and 1-bit pixel perturbation all fail.
    assert!(region_rmse(&p1_without_text, &oracle_p1, SCREEN).unwrap() > 0.0);
    assert!(region_rmse(&p2_without_text, &oracle_p2, SCREEN).unwrap() > 0.0);
    assert!(region_rmse(&pre_ramp, &oracle_p1, SCREEN).unwrap() > 0.0);
    assert!(region_rmse(&p1, &oracle_p2, SCREEN).unwrap() > 0.0);

    let x = 41;
    let y = 64;
    let offset = (y * WIDTH + x) * 3;
    let right: [u8; 3] = p1.pixels[offset..offset + 3].try_into().unwrap();
    let mut left = right;
    left[0] ^= 1;
    p1.pixels[offset..offset + 3].copy_from_slice(&left);
    assert_eq!(
        first_mismatch(&p1, &oracle_p1, SCREEN).unwrap(),
        Some(Mismatch { x, y, left, right })
    );
    assert!(region_rmse(&p1, &oracle_p1, SCREEN).unwrap() > 0.0);
}
