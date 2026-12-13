//! The same draw list and compositing path used for Godot's menu layers.
//! Synthetic sheets give each source position an independent colour. Only
//! the window descriptions and the session come from the sandbox pack.
use psiv_data::{GameData, PackOverlay};
use psiv_frame::camp::{CampChrome, CampMenu, Quad, rasterize};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::{Layer, Rect};
use psiv_runtime::{Button, CampPage, Pad, Session};

fn sheet(w: i32, h: i32, id: u8) -> Sheet {
    let bytes = (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| [id + (x >> 8) as u8, x as u8, y as u8, 255]))
        .collect();
    Sheet::from_rgba(w, h, bytes).unwrap()
}

fn setup() -> (Session, CampChrome) {
    let pack = psiv_testkit::sandbox_pack();
    let data = GameData::load(&pack).unwrap();
    let chrome = CampChrome::new(
        &sheet(1024, 8, 1),
        sheet(128, 48, 8),
        &data.dialogue().unwrap(),
    )
    .unwrap();
    let mut session = Session::start(data)
        .with_battles(psiv_data::BattleFiles::load(&pack).unwrap())
        .field()
        .unwrap();
    assert!(session.open_camp_menu());
    (session, chrome)
}

fn plane(quads: &[Quad]) -> Layer {
    let mut plane = Surface::default();
    rasterize(quads, &mut plane).expect("all sources fit");
    plane.layer()
}

#[test]
fn the_sandbox_window_plane_is_repeatable_and_the_cursor_moves_with_the_session() {
    let (mut session, _) = setup();
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let set = session.runtime().data().dialogue().unwrap();
    let chrome = CampChrome::new(
        &Sheet::read_indexed(&overlay, &set.window.png).unwrap(),
        Sheet::read_indexed(&overlay, "dialogue/menu_font.png").unwrap(),
        &set,
    )
    .unwrap();
    let menu = CampMenu::default();
    let before = session.camp_view().unwrap().clone();
    let first = menu.draw_list(&before, &chrome);
    let repeat = menu.draw_list(session.camp_view().unwrap(), &chrome);
    assert!(!first.is_empty());
    assert_eq!(first.len(), repeat.len());
    assert!(first.iter().zip(&repeat).all(|(a, b)| a.same(b)));
    let layer = plane(&first);
    assert_eq!(layer.rgb(), plane(&repeat).rgb());
    assert!(layer.covered(Rect::new(0, 136, 320, 48)).is_err());
    assert_eq!(session.camp_view(), Some(&before));
    session.frame(Pad::NEUTRAL.with(Button::Down));
    let after = session.camp_view().unwrap();
    assert_eq!(after.root_selection, 1);
    let next = menu.draw_list(after, &chrome);
    assert!(first.iter().zip(&next).any(|(a, b)| !a.same(b)));
    // A replacement sheet at the same coordinates must also invalidate
    // the bridge's draw-list cache.
    let (_, other) = setup();
    assert!(!first[0].same(&menu.draw_list(&before, &other)[0]));
}

#[test]
fn shop_and_camp_text_use_their_own_slashes_and_the_board_can_split_the_lines() {
    let (_, chrome) = setup();
    let mut text = Vec::new();
    chrome.push_text(&mut text, "A /?", (1, 1));
    let camp = plane(&text);
    assert_eq!(camp.pixel(8, 8), Some([8, 0, 0]));
    assert_eq!(camp.pixel(16, 8), Some([1, 0, 0]));
    // Window character $77, eight pixels per tile, from the strip.
    assert_eq!(camp.pixel(24, 8), Some([4, 184, 0]));
    assert_eq!(camp.pixel(32, 8), Some([8, 16, 24]));
    let (glyphs, words) = chrome.text_parts("A /?", (1, 1));
    assert_eq!((glyphs.len(), words.len()), (2, 2));
    assert!(plane(&glyphs).covered(Rect::new(16, 8, 16, 8)).is_err());
    assert!(plane(&words).covered(Rect::new(8, 8, 8, 8)).is_err());
    let mut combined = words;
    combined.extend(glyphs);
    assert_eq!(plane(&combined).rgb(), camp.rgb());

    text.clear();
    chrome.push_shop_text(&mut text, "A /?\n☀", (1, 1));
    let shop = plane(&text);
    assert_eq!(shop.pixel(16, 8), Some([1, 0, 0]));
    // Neither slash nor sun has a glyph on the retail font sheet.
    assert_eq!(shop.pixel(24, 8), camp.pixel(32, 8));
    assert_eq!(shop.pixel(8, 16), camp.pixel(32, 8));
}

#[test]
fn the_forward_arrow_is_flipped_once() {
    let (_, chrome) = setup();
    let layer = plane(&[
        chrome.window_word(0x6E6, (4, 2)).unwrap(),
        chrome.town_arrow_ahead((5, 2)),
    ]);
    for x in 0..8 {
        assert_eq!(layer.pixel(32 + x, 16), Some([4, 48 + x as u8, 0]));
        assert_eq!(layer.pixel(32 + x, 16), layer.pixel(47 - x, 16));
    }
}

#[test]
fn the_status_portrait_covers_its_frame_and_goes_away_on_other_pages() {
    let (mut session, chrome) = setup();
    for button in [
        Button::Down,
        Button::Down,
        Button::Down,
        Button::Down,
        Button::Speak,
        Button::Speak,
    ] {
        session.frame(Pad::NEUTRAL.with(button));
        session.frame(Pad::NEUTRAL);
    }
    let status = session.camp_view().unwrap();
    assert_eq!(status.page, CampPage::Status);
    let character = &status.snapshot.party[status.status_selection];
    let mut menu = CampMenu::default();
    let without = plane(&menu.draw_list(status, &chrome));
    menu.set_portrait(character.id, sheet(80, 80, 30));
    let with = plane(&menu.draw_list(status, &chrome));
    assert_ne!(without.pixel(24, 16), with.pixel(24, 16));
    assert_eq!(with.pixel(24, 16), Some([30, 0, 0]));
    assert_eq!(with.pixel(103, 95), Some([30, 79, 79]));
    assert_eq!(with.pixel(104, 95), without.pixel(104, 95));
    session.frame(Pad::NEUTRAL.with(Button::Cancel));
    let back = session.camp_view().unwrap();
    assert_eq!(back.page, CampPage::State);
    let current = plane(&menu.draw_list(back, &chrome));
    assert_eq!(
        current.rgb(),
        plane(&CampMenu::default().draw_list(back, &chrome)).rgb()
    );
}

#[test]
fn a_bad_blit_clears_the_whole_plane_including_an_earlier_frame() {
    let (session, _) = setup();
    let set = session.runtime().data().dialogue().unwrap();
    assert!(CampChrome::new(&sheet(8, 8, 1), sheet(128, 48, 8), &set).is_none());
    let chrome = CampChrome::new(&sheet(1024, 8, 1), sheet(8, 8, 8), &set).unwrap();
    let mut plane = Surface::default();
    let mut text = vec![];
    chrome.push_text(&mut text, "A", (1, 1));
    rasterize(&text, &mut plane).unwrap();
    let first = plane.layer();
    assert_eq!(first.pixel(8, 8), Some([8, 0, 0]));
    first.covered(Rect::new(8, 8, 8, 8)).unwrap();
    chrome.push_text(&mut text, "B", (2, 1));
    assert_eq!(
        rasterize(&text, &mut plane),
        Err((Rect::new(8, 0, 8, 8), Rect::new(16, 8, 8, 8)))
    );
    assert!(plane.rgba().iter().all(|&b| b == 0));
}
