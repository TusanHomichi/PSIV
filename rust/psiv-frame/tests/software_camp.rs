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

// The sandbox itself has no counters. Add two to a writable test copy
// so normal session inputs supply the shop view even in a source-only run.
fn shop_session() -> Session {
    use serde_json::json;
    let temp = psiv_testkit::scratch_dir("shop-windows");
    let pack = temp.join("pack");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), &pack);
    let counters = json!({
        "counters":[
            {"id":0, "kind":"inn","map_id":0,"x_cell":1,"y_cell":1,"inn_index":0,"portrait":"0x100000"},
            {"id":1, "kind":"shop","map_id":1,"x_cell":2,"y_cell":1,"shop_inventory_index":0,"portrait":"0x200000"}
        ],
        "inventories":[{"index":0,"items":[
            {"item_id":1,"display_name":"A","symbol":"Test","description":"A","buy_price":37}
        ]}],
        "inns":[{"index":0,"rate_per_character":3,"text_variant":0}]
    });
    std::fs::write(pack.join("shops.json"), counters.to_string()).unwrap();
    Session::start(GameData::load(&pack).unwrap())
        .with_battles(psiv_data::BattleFiles::load(&pack).unwrap())
        .field()
        .unwrap()
}

fn press_counter(session: &mut Session, button: Button) {
    session.frame(Pad::new(button));
    session.frame(Pad::NEUTRAL);
}

#[test]
fn the_counter_portrait_tiles_and_clips_at_the_slot_on_both_pages() {
    use std::sync::Arc;
    let (_, chrome) = setup();
    let mut session = shop_session();
    for index in [0, 1] {
        assert!(session.open_shop_counter(index));
        let view = session.shop_view().unwrap();
        let fallback = plane(&chrome.shop(view, None));
        for (w, h) in [(7, 5), (48, 48), (50, 58)] {
            let picture = Arc::new(sheet(w, h, 60));
            let list = chrome.shop(view, Some(&picture));
            let rendered = plane(&list);
            for (x, y) in [(0, 0), (7, 5), (45, 39), (47, 47)] {
                assert_eq!(
                    rendered.pixel(48 + x, 56 + y),
                    Some([60, (x % w as usize) as u8, (y % h as usize) as u8])
                );
            }
            for (x, y) in [(47, 56), (96, 56), (48, 104)] {
                assert_eq!(rendered.pixel(x, y), fallback.pixel(x, y));
            }
            assert_ne!(rendered.rgb(), fallback.rgb());
            assert_eq!(plane(&chrome.shop(view, None)).rgb(), fallback.rgb());
        }
    }
}

#[test]
fn each_pair_has_two_markers_and_only_one_is_selected() {
    let (_, chrome) = setup();
    let mut session = shop_session();
    let red = [4, 64, 0];
    let hollow = [4, 56, 0];
    let check = |s: &Session, x: usize, y: usize, second: bool| {
        let v = s.shop_view().unwrap();
        let p = plane(&chrome.shop(v, None));
        assert_eq!(p.pixel(x, y), Some(if second { hollow } else { red }));
        assert_eq!(p.pixel(x, y + 16), Some(if second { red } else { hollow }));
    };
    for index in [0, 1] {
        assert!(session.open_shop_counter(index));
        session.frame(Pad::NEUTRAL);
        press_counter(&mut session, Button::Speak);
        let x = if index == 0 { 56 } else { 48 };
        check(&session, x, 120, false);
        press_counter(&mut session, Button::Down);
        check(&session, x, 120, true);
    }
    press_counter(&mut session, Button::Up);
    press_counter(&mut session, Button::Speak);
    let v = session.shop_view().unwrap();
    assert_eq!(v.page, psiv_runtime::ShopPage::BuyList);
    let p = plane(&chrome.shop(v, None));
    assert_eq!(p.pixel(120, 56), Some(red));
    // The trade confirmation must not obscure the BUY/SELL border yet.
    let mut border = vec![];
    chrome.push_frame_cells(&mut border, 5, 14, 8, 5);
    assert_eq!(p.pixel(64, 112), plane(&border).pixel(64, 112));
    press_counter(&mut session, Button::Speak);
    assert_eq!(
        session.shop_view().unwrap().page,
        psiv_runtime::ShopPage::BuyConfirm
    );
    check(&session, 64, 112, false);
    press_counter(&mut session, Button::Down);
    check(&session, 64, 112, true);
}

#[test]
fn the_purse_and_stock_price_share_a_fixed_right_edge() {
    let (_, chrome) = setup();
    let mut session = shop_session();
    assert!(session.open_shop_counter(1));
    let mut view = session.shop_view().unwrap().clone();
    view.page = psiv_runtime::ShopPage::BuyList;
    for n in [0, 7, 86, 987, 12_345] {
        view.money = n;
        view.stock[0].price = n;
        let p = plane(&chrome.shop(&view, None));
        let mut expected = Vec::new();
        let digits = n.to_string();
        let len = digits.len() as i32;
        chrome.push_shop_text(&mut expected, &digits, (10 - len, 3));
        chrome.push_shop_text(&mut expected, "MST", (11, 3));
        chrome.push_shop_text(&mut expected, &digits, (33 - len, 7));
        let reference = plane(&expected);
        for (left, row, count) in [(10 - len, 3, len), (11, 3, 3), (33 - len, 7, len)] {
            let rect = Rect::new(left * 8, row * 8, count * 8, 8);
            reference.covered(rect).unwrap();
            p.covered(rect).unwrap();
            for y in row * 8..(row + 1) * 8 {
                for x in left * 8..(left + count) * 8 {
                    assert_eq!(
                        p.pixel(x as usize, y as usize),
                        reference.pixel(x as usize, y as usize)
                    );
                }
            }
        }
    }
}
