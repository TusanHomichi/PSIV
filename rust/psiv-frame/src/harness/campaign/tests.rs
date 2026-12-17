use super::camp_debug_menu;
use crate::Layer;
use crate::camp::{CampChrome, CampMenu};
use crate::surface::{Sheet, Surface};
use crate::window::{Quad, rasterize};
use psiv_data::{BattleFiles, GameData};
use psiv_runtime::{CampPage, CampView, Session};

const CHILD_CURSOR_PATTERN: u16 = 0x6E7;

fn synthetic_sheet(w: i32, h: i32, id: u8) -> Sheet {
    let bytes = (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| [id + (x >> 8) as u8, x as u8, y as u8, 255]))
        .collect();
    Sheet::from_rgba(w, h, bytes).expect("synthetic sheet builds")
}

fn sandbox_camp_fixture() -> (CampView, CampChrome) {
    let pack = psiv_testkit::sandbox_pack();
    let data = GameData::load(&pack).expect("sandbox pack loads");
    let chrome = CampChrome::new(
        &synthetic_sheet(1024, 8, 1),
        synthetic_sheet(128, 48, 8),
        &data.dialogue().expect("sandbox dialogue loads"),
    )
    .expect("sandbox camp chrome builds");
    let mut session = Session::start(data)
        .with_battles(BattleFiles::load(&pack).unwrap())
        .field()
        .expect("sandbox field boots");
    assert!(session.open_camp_menu());
    let mut view = session.camp_view().expect("camp view opens").clone();
    // Give each cursor row a party member, even in the one-player sandbox.
    view.snapshot
        .party
        .resize(3, view.snapshot.party[0].clone());
    (view, chrome)
}

fn render_layer(quads: &[Quad]) -> Layer {
    let mut surface = Surface::default();
    rasterize(quads, &mut surface).expect("camp quads rasterize");
    surface.layer()
}

fn rendered_cursor(
    menu: &CampMenu,
    chrome: &CampChrome,
    view: &CampView,
    slots: &[(usize, usize)],
) -> usize {
    let cursor = chrome
        .window_word(CHILD_CURSOR_PATTERN, (0, 0))
        .expect("child cursor word");
    let cursor_pixel = render_layer(&[cursor]).pixel(0, 0).expect("cursor pixel");
    let layer = render_layer(&menu.draw_list(view, chrome));
    let matches: Vec<usize> = slots
        .iter()
        .enumerate()
        .filter_map(|(index, &(col, row))| {
            (layer.pixel(col * 8, row * 8) == Some(cursor_pixel)).then_some(index)
        })
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "expected exactly one rendered cursor for {:?}, found {matches:?}",
        view.page
    );
    matches[0]
}

#[test]
fn camp_debug_menu_target_matches_rendered_cursor_on_loot_confirm_pages() {
    let (base, chrome) = sandbox_camp_fixture();
    let menu = CampMenu::default();
    let confirm_slots = [(4, 14), (4, 16)];

    for page in [CampPage::LootDiscardConfirm, CampPage::LootReturnConfirm] {
        for confirm in [0usize, 1] {
            let mut view = base.clone();
            view.page = page;
            view.confirm_selection = confirm;
            view.target_selection = confirm ^ 1;

            let rendered = rendered_cursor(&menu, &chrome, &view, &confirm_slots);
            assert_eq!(rendered, confirm);
            assert_eq!(
                camp_debug_menu(&view)["target"].as_u64(),
                Some(rendered as u64),
                "{page:?} with confirm={confirm}, target={}",
                view.target_selection
            );
        }
    }
}

#[test]
fn camp_debug_menu_target_retains_target_selection_on_other_pages() {
    let (base, chrome) = sandbox_camp_fixture();
    let menu = CampMenu::default();
    let target_slots = [(19, 7), (19, 8), (19, 9)];

    for page in [CampPage::AbilityTarget, CampPage::ItemTarget] {
        for target in [0usize, 1, 2] {
            for confirm in [0usize, 1] {
                let mut view = base.clone();
                view.page = page;
                view.target_selection = target;
                view.confirm_selection = confirm;

                let rendered = rendered_cursor(&menu, &chrome, &view, &target_slots);
                assert_eq!(rendered, target);
                assert_eq!(
                    camp_debug_menu(&view)["target"].as_u64(),
                    Some(rendered as u64),
                    "{page:?} with target={target}, confirm={confirm}"
                );
            }
        }
    }
}
