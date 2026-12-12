//! The message box's draw list against the committed MIT sandbox pack: where
//! the frame, glyphs, portrait and arrow go, and in which order.

use psiv_data::{DialogueSet, Role};
use psiv_runtime::{DialogueChoiceView, DialogueView};

use super::{Art, Blit, DialogueLayout};
use crate::frame::Rect;

fn sandbox() -> DialogueSet {
    DialogueSet::load(&psiv_testkit::sandbox_pack()).expect("the sandbox dialogue set loads")
}

fn view(lines: &[&str], revealed: usize) -> DialogueView {
    let total = lines.iter().map(|line| line.chars().count()).sum();
    DialogueView {
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        revealed,
        total,
        portrait: None,
        talk_portrait_slot: None,
        page_end: None,
        waiting: false,
        dismissable: false,
        open_cells: 34,
        choice: None,
        tree: 0,
        scene_dialogue: false,
        cutscene_portrait: false,
    }
}

fn of(blits: &[Blit], art: impl Fn(Art) -> bool) -> Vec<Blit> {
    blits.iter().copied().filter(|blit| art(blit.art)).collect()
}

#[test]
fn the_box_is_centred_at_the_row_in_the_pack() {
    let mut set = sandbox();
    let original = DialogueLayout::new(&set).unwrap();
    let rect = set.window.text_window.rect;
    assert_eq!(original.origin(), (rect.x, rect.y));
    assert_eq!(original.size(), (rect.width, rect.height));

    set.window.text_window.rect.x = 8;
    set.window.text_window.rect.y = 144;
    let layout = DialogueLayout::new(&set).unwrap();
    let rect = set.window.text_window.rect;
    assert_eq!(layout.origin(), (24, 144));
    assert_eq!(layout.size(), (rect.width, rect.height));
}

#[test]
fn a_full_box_lays_every_cell_once_then_the_text() {
    let layout = DialogueLayout::new(&sandbox()).unwrap();
    let list = layout.draw_list(&view(&["AB", "C"], 3));
    let cells = of(&list.blits, |art| matches!(art, Art::Window(_)));
    assert_eq!(cells.len(), 34 * 6);
    assert_eq!(
        cells[0],
        Blit {
            art: Art::Window(Role::Fill),
            src: Rect::new(0, 0, 8, 8),
            x: 8,
            y: 8,
        }
    );
    let glyphs = of(&list.blits, |art| art == Art::Font);
    let at: Vec<(i32, i32)> = glyphs.iter().map(|blit| (blit.x, blit.y)).collect();
    assert_eq!(at, [(8, 8), (16, 8), (8, 24)]);
    assert!(
        glyphs
            .iter()
            .all(|blit| (blit.src.width, blit.src.height) == (8, 16))
    );
    let first_glyph = list.blits.iter().position(|blit| blit.art == Art::Font);
    assert_eq!(
        first_glyph,
        Some(cells.len()),
        "the text draws over the frame"
    );
    assert!(list.missing_glyphs.is_empty());
}

#[test]
fn the_reveal_budget_stops_the_text() {
    let layout = DialogueLayout::new(&sandbox()).unwrap();
    for revealed in 0..=3 {
        let list = layout.draw_list(&view(&["AB", "C"], revealed));
        assert_eq!(of(&list.blits, |art| art == Art::Font).len(), revealed);
    }
}

#[test]
fn an_opening_box_grows_from_the_centre_without_its_text() {
    let layout = DialogueLayout::new(&sandbox()).unwrap();
    let mut opening = view(&["AB"], 2);
    opening.open_cells = 6;
    let list = layout.draw_list(&opening);
    let left = list.blits.iter().map(|blit| blit.x).min();
    assert_eq!(left, Some((34 - 6) / 2 * 8));
    assert_eq!(list.blits.len(), 6 * 6, "frame cells only");
    opening.open_cells = 1;
    assert!(layout.draw_list(&opening).blits.is_empty());
}

#[test]
fn the_portrait_follows_the_frame_and_the_text_and_the_arrow_draws_last() {
    let set = sandbox();
    let layout = DialogueLayout::new(&set).unwrap();
    let mut page = view(&["AB"], 2);
    page.portrait = Some(1);
    page.waiting = true;
    let list = layout.draw_list(&page);
    let text = set.window.text_window.rect;
    let portrait = set.window.portrait_window.rect;
    let arrow = &set.trees.window.scroll_arrow;
    let last = list.blits.last().copied().expect("blits");
    assert_eq!(last.art, Art::ScrollArrow);
    assert_eq!(
        (last.x, last.y),
        (arrow.screen_x - text.x, arrow.screen_y - text.y)
    );
    let drawn = list.blits[list.blits.len() - 2];
    assert_eq!(drawn.art, Art::Portrait(1));
    assert_eq!(
        (drawn.x, drawn.y),
        (portrait.x - text.x, portrait.y - text.y)
    );

    page.revealed = 1;
    let typing = layout.draw_list(&page);
    assert!(
        typing.blits.iter().all(|blit| blit.art != Art::ScrollArrow),
        "no arrow before the page is typed"
    );
}

#[test]
fn a_choice_draws_only_where_the_pack_has_its_window() {
    let mut layout = DialogueLayout::new(&sandbox()).unwrap();
    assert!(
        !layout.has_choice(),
        "the sandbox pack has no YES/NO record"
    );
    let mut asking = view(&["AB"], 2);
    asking.choice = Some(DialogueChoiceView {
        cursor: 1,
        ready: true,
    });
    let list = layout.draw_list(&asking);
    assert!(
        list.blits
            .iter()
            .all(|blit| !matches!(blit.art, Art::MenuFont | Art::ChoiceCursor))
    );
    assert_eq!(
        layout.load_choice(|| panic!("unexpected choice load")),
        None::<()>
    );
}

#[test]
fn missing_choice_art_omits_the_border_too() {
    let mut layout = DialogueLayout::new(&sandbox()).unwrap();
    let mut asking = view(&["AB"], 2);
    asking.choice = Some(DialogueChoiceView {
        cursor: 1,
        ready: true,
    });
    let plain = layout.draw_list(&asking);
    layout.choice = Some(super::ChoiceLayout {
        origin: (200, -48),
        cells: (7, 6),
    });
    assert_eq!(layout.load_choice(|| Some(())), Some(()));
    let prompt = layout.draw_list(&asking);
    assert!(prompt.blits.iter().any(|b| b.art == Art::ChoiceCursor));
    assert_eq!(layout.load_choice(|| None::<()>), None);
    assert_eq!(layout.draw_list(&asking), plain);
}

#[test]
fn a_character_without_a_glyph_is_reported_and_spends_its_place() {
    let layout = DialogueLayout::new(&sandbox()).unwrap();
    let list = layout.draw_list(&view(&["A\u{2603}B"], 3));
    assert_eq!(list.missing_glyphs, ['\u{2603}']);
    let at: Vec<i32> = of(&list.blits, |art| art == Art::Font)
        .iter()
        .map(|blit| blit.x)
        .collect();
    assert_eq!(at, [8, 24]);
}
