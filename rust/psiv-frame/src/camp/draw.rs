//! Camp window drawing: one page builder per menu mode.
//!
//! The retail rectangles, window words and fonts come from `chrome`; this
//! module only decides which page the current mode shows and which summary
//! values ride along with it.

use psiv_runtime::{
    CampCharacter, CampPage, CampView, ROOT_OPTIONS, SYSTEM_OPTIONS, WindowRecord, WindowTeardown,
};

use super::chrome::CampChrome;
use super::layout::{
    self, CHARACTER_SUMMARY, CHILD_CURSOR_PATTERN, ITEM_EMPTY_TEXT, ITEM_MESSAGE, MESETA,
    ROOT_CURSOR_CELL, ROOT_MENU, ROOT_TEXT, SAVE_SLOT_TEXT, SAVE_SLOTS_OPTIONS,
    SELECTED_CURSOR_PATTERN, STATE_CURSOR_CELL, STATE_SAVE_OPTIONS, STATE_SAVE_TEXT, STATE_TEXT,
    STATUS_EQUIPMENT, STATUS_EXP, STATUS_INFO, STATUS_PORTRAIT, STATUS_STATS, STATUS_TEXT,
};
use super::status::{draw_level, draw_status_pair, draw_status_text};
use super::{CampMenu, DrawList, ITEM_LIST, ITEM_TARGET};
use crate::window::Quad;

impl CampMenu {
    /// Draw in retail stacking order. The portrait covers the window
    /// behind it, and vanishes on the first step of window teardown.
    #[must_use]
    pub fn draw_list(&self, view: &CampView, chrome: &CampChrome) -> Vec<Quad> {
        let mut list = DrawList {
            quads: Vec::new(),
            portrait: None,
            windows: Vec::new(),
        };
        match view.page {
            CampPage::TravelTowns | CampPage::TravelReady if view.travel_item_slot.is_some() => {
                self.draw_item_list(view, chrome, &mut list);
                self.draw_travel_overlay(view, chrome, &mut list);
            }
            CampPage::AbilityCharacters
            | CampPage::AbilityList
            | CampPage::AbilityTarget
            | CampPage::AbilityResult
            | CampPage::TravelTowns
            | CampPage::TravelReady => self.draw_abilities(view, chrome, &mut list),
            CampPage::LootMessage
            | CampPage::LootItems
            | CampPage::LootDiscardConfirm
            | CampPage::LootReturnConfirm
            | CampPage::LootBlocked => self.draw_loot(view, chrome, &mut list),
            CampPage::Root => self.draw_root(view, chrome, &mut list, true),
            CampPage::ItemEmpty => self.draw_item_empty(view, chrome, &mut list),
            CampPage::ItemList => self.draw_item_list(view, chrome, &mut list),
            CampPage::ItemTarget => self.draw_item_target(view, chrome, &mut list),
            CampPage::ItemResult => self.draw_item_result(view, chrome, &mut list),
            CampPage::EquipCharacters => self.draw_equip_characters(view, chrome, &mut list),
            CampPage::EquipStats => self.draw_equip_stats(view, chrome, &mut list),
            CampPage::EquipItems => self.draw_equip_items(view, chrome, &mut list),
            CampPage::EquipHands => self.draw_equip_hands(view, chrome, &mut list),
            CampPage::EquipResult => self.draw_equip_result(view, chrome, &mut list),
            CampPage::State => self.draw_state(view, chrome, &mut list),
            CampPage::Order | CampPage::OrderDone | CampPage::OrderAlone => {
                self.draw_order(view, chrome, &mut list)
            }
            CampPage::SaveSlots => self.draw_save_slots(view, chrome, &mut list),
            CampPage::SaveResult => self.draw_save_result(view, chrome, &mut list),
            CampPage::Status => self.draw_status(view, chrome, &mut list),
            CampPage::SystemRoot => self.draw_system_root(view, chrome, &mut list),
            CampPage::SystemMessageSpeed => {
                self.draw_system_speed(view, chrome, &mut list, "MESSAGE SPEED", view.message_speed)
            }
            CampPage::SystemBattleSpeed => {
                self.draw_system_speed(view, chrome, &mut list, "BATTLE SPEED", view.battle_speed)
            }
            CampPage::MacroNotice
            | CampPage::MacroList
            | CampPage::MacroEraseConfirm
            | CampPage::MacroPickMember
            | CampPage::MacroPickAction
            | CampPage::MacroPickAbility => self.draw_macro(view, chrome, &mut list),
            CampPage::Unsupported => self.draw_unsupported(view, chrome, &mut list),
        }
        if let Some(teardown) = view.teardown.as_ref() {
            close_windows(&mut list, teardown, chrome);
        }
        list.quads.extend(list.portrait);
        list.quads
    }

    pub(super) fn draw_root(
        &self,
        view: &CampView,
        chrome: &CampChrome,
        list: &mut DrawList,
        meseta: bool,
    ) {
        // The cartridge's order (`Win_MenuOptions`, `ps4.asm:117201-117247`):
        // the options, the stats, the meseta, each window's contents with it.
        frame(chrome, list, ROOT_MENU);
        draw_root_options(view, chrome, &mut list.quads);
        let cursor = (
            ROOT_CURSOR_CELL.0,
            ROOT_CURSOR_CELL.1 + view.root_selection as i32 * 2,
        );
        if let Some(quad) = chrome.window_word(SELECTED_CURSOR_PATTERN, cursor) {
            list.quads.push(quad);
        }
        frame(chrome, list, CHARACTER_SUMMARY);
        if let Some(character) = view.snapshot.party.first() {
            draw_summary(chrome, &mut list.quads, character);
        }
        if meseta {
            draw_meseta(chrome, list, view.snapshot.money);
        }
    }

    fn draw_item_empty(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_root(view, chrome, list, true);
        frame(chrome, list, ITEM_MESSAGE);
        draw_text(
            chrome,
            &mut list.quads,
            ITEM_EMPTY_TEXT.text,
            ITEM_EMPTY_TEXT.cell,
        );
    }

    fn draw_item_list(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_root(view, chrome, list, true);
        frame(chrome, list, ITEM_LIST);
        let page = view.item_selection / 8;
        for (row, item) in view
            .snapshot
            .inventory
            .iter()
            .skip(page * 8)
            .take(8)
            .enumerate()
        {
            draw_text(
                chrome,
                &mut list.quads,
                &item.name,
                (16, 3 + row as i32 * 2),
            );
        }
        if view.snapshot.inventory.len() > 8 {
            draw_text(
                chrome,
                &mut list.quads,
                &format!(
                    "PAGE {}/{}",
                    page + 1,
                    view.snapshot.inventory.len().div_ceil(8)
                ),
                (16, 20),
            );
        }
        if !view.snapshot.inventory.is_empty()
            && let Some(quad) = chrome.window_word(
                CHILD_CURSOR_PATTERN,
                (15, 3 + (view.item_selection % 8) as i32 * 2),
            )
        {
            list.quads.push(quad);
        }
    }

    fn draw_item_target(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_item_list(view, chrome, list);
        frame(chrome, list, ITEM_TARGET);
        for (row, character) in view.snapshot.party.iter().enumerate() {
            draw_text(
                chrome,
                &mut list.quads,
                &character.name,
                (20, 7 + row as i32),
            );
        }
        if !view.snapshot.party.is_empty()
            && let Some(quad) =
                chrome.window_word(CHILD_CURSOR_PATTERN, (19, 7 + view.target_selection as i32))
        {
            list.quads.push(quad);
        }
    }

    fn draw_item_result(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_root(view, chrome, list, true);
        frame(chrome, list, ITEM_MESSAGE);
        draw_text(chrome, &mut list.quads, &view.message, (8, 22));
    }

    pub(super) fn draw_state(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_root(view, chrome, list, true);
        // STATE_OPTIONS is the oracle-pinned retail two-row rectangle. This
        // modern branch adds SAVE without rewriting that retail constant.
        frame(chrome, list, STATE_SAVE_OPTIONS);
        for text in STATE_TEXT {
            draw_text(chrome, &mut list.quads, text.text, text.cell);
        }
        draw_text(
            chrome,
            &mut list.quads,
            STATE_SAVE_TEXT.text,
            STATE_SAVE_TEXT.cell,
        );
        let cursor = (
            STATE_CURSOR_CELL.0,
            STATE_CURSOR_CELL.1 + view.state_selection as i32 * 2,
        );
        if let Some(quad) = chrome.window_word(CHILD_CURSOR_PATTERN, cursor) {
            list.quads.push(quad);
        }
    }

    fn draw_save_slots(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_root(view, chrome, list, true);
        frame(chrome, list, SAVE_SLOTS_OPTIONS);
        for text in SAVE_SLOT_TEXT {
            draw_text(chrome, &mut list.quads, text.text, text.cell);
        }
        if let Some(quad) = chrome.window_word(
            CHILD_CURSOR_PATTERN,
            (10, 8 + view.save_selection as i32 * 2),
        ) {
            list.quads.push(quad);
        }
    }

    fn draw_save_result(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_save_slots(view, chrome, list);
        frame(chrome, list, ITEM_MESSAGE);
        draw_text(chrome, &mut list.quads, &view.message, (8, 22));
    }

    fn draw_status(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        let Some(character) = view.snapshot.party.get(view.status_selection) else {
            return;
        };
        for rect in [
            STATUS_PORTRAIT,
            STATUS_INFO,
            STATUS_STATS,
            STATUS_EQUIPMENT,
            STATUS_EXP,
            MESETA,
        ] {
            frame(chrome, list, rect);
        }
        draw_text(
            chrome,
            &mut list.quads,
            STATUS_TEXT[19].text,
            STATUS_TEXT[19].cell,
        );
        draw_status_text(chrome, &mut list.quads, character, view.snapshot.money);
        if let Some(portrait) = self.portraits.get(&character.id) {
            list.portrait = Some(Quad::whole(portrait, STATUS_PORTRAIT.pixels()));
        }
    }

    fn draw_macro(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        use layout::CellRect;
        self.draw_root(view, chrome, list, false);
        if view.page == CampPage::MacroNotice {
            frame(chrome, list, ITEM_MESSAGE);
            draw_text(chrome, &mut list.quads, &view.message, (15, 22));
            return;
        }
        // Macro letter list A..H on the left + selected slot details on the right.
        let letters_rect = CellRect {
            x: 10,
            y: 1,
            w: 5,
            h: 18,
        };
        let detail_rect = CellRect {
            x: 16,
            y: 1,
            w: 22,
            h: 14,
        };
        frame(chrome, list, letters_rect);
        for (row, slot) in view.macro_draft.slots.iter().enumerate() {
            let y = 2 + row as i32 * 2;
            draw_text(chrome, &mut list.quads, &slot.letter.to_string(), (13, y));
            if row == view.macro_draft.slot
                && let Some(quad) = chrome.window_word(CHILD_CURSOR_PATTERN, (11, y))
            {
                list.quads.push(quad);
            }
        }
        frame(chrome, list, detail_rect);
        if let Some(selected) = view.macro_draft.slots.get(view.macro_draft.slot) {
            for (idx, entry) in selected.entries.iter().enumerate() {
                let text = format!("{:<5} {}", entry.character_name, entry.command_label);
                draw_text(chrome, &mut list.quads, &text, (17, 2 + idx as i32 * 2));
            }
        }
        match view.page {
            CampPage::MacroEraseConfirm => {
                frame(chrome, list, ITEM_MESSAGE);
                draw_text(chrome, &mut list.quads, &view.message, (15, 22));
                let confirm_rect = CellRect {
                    x: 24,
                    y: 15,
                    w: 8,
                    h: 6,
                };
                frame(chrome, list, confirm_rect);
                draw_text(chrome, &mut list.quads, "YES", (27, 16));
                draw_text(chrome, &mut list.quads, "NO", (27, 18));
                if let Some(quad) = chrome.window_word(
                    CHILD_CURSOR_PATTERN,
                    (25, 16 + view.macro_draft.erase_confirm as i32 * 2),
                ) {
                    list.quads.push(quad);
                }
            }
            CampPage::MacroPickMember => {
                let rect = CellRect {
                    x: 16,
                    y: 15,
                    w: 12,
                    h: 11,
                };
                frame(chrome, list, rect);
                for (row, (_, name)) in view.macro_draft.remaining_members.iter().enumerate() {
                    draw_text(chrome, &mut list.quads, name, (19, 16 + row as i32 * 2));
                }
                if !view.macro_draft.remaining_members.is_empty()
                    && let Some(quad) = chrome.window_word(
                        CHILD_CURSOR_PATTERN,
                        (17, 16 + view.macro_draft.member_cursor as i32 * 2),
                    )
                {
                    list.quads.push(quad);
                }
            }
            CampPage::MacroPickAction => {
                let rect = CellRect {
                    x: 16,
                    y: 15,
                    w: 12,
                    h: 12,
                };
                frame(chrome, list, rect);
                for (row, label) in psiv_runtime::MACRO_ACTIONS.iter().enumerate() {
                    draw_text(chrome, &mut list.quads, label, (19, 16 + row as i32 * 2));
                }
                if let Some(quad) = chrome.window_word(
                    CHILD_CURSOR_PATTERN,
                    (17, 16 + view.macro_draft.action_cursor as i32 * 2),
                ) {
                    list.quads.push(quad);
                }
            }
            CampPage::MacroPickAbility => {
                let rect = CellRect {
                    x: 16,
                    y: 15,
                    w: 18,
                    h: 11,
                };
                frame(chrome, list, rect);
                let page = view.macro_draft.ability_cursor / 4;
                for (row, (_, name)) in view
                    .macro_draft
                    .ability_options
                    .iter()
                    .skip(page * 4)
                    .take(4)
                    .enumerate()
                {
                    draw_text(chrome, &mut list.quads, name, (19, 16 + row as i32 * 2));
                }
                if !view.macro_draft.ability_options.is_empty()
                    && let Some(quad) = chrome.window_word(
                        CHILD_CURSOR_PATTERN,
                        (17, 16 + (view.macro_draft.ability_cursor % 4) as i32 * 2),
                    )
                {
                    list.quads.push(quad);
                }
            }
            _ => {}
        }
    }

    fn draw_unsupported(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        self.draw_root(view, chrome, list, true);
        frame(chrome, list, ITEM_MESSAGE);
        draw_text(chrome, &mut list.quads, &view.message, (8, 22));
    }

    fn draw_system_root(&self, view: &CampView, chrome: &CampChrome, list: &mut DrawList) {
        let rect = layout::CellRect::new(10, 2, 13, 10);
        frame(chrome, list, rect);
        draw_text(chrome, &mut list.quads, "SYS", (14, 10));
        for (row, label) in SYSTEM_OPTIONS.iter().enumerate() {
            draw_text(chrome, &mut list.quads, label, (13, 3 + row as i32 * 2));
        }
        draw_selectors(chrome, &mut list.quads, (11, 3), SYSTEM_OPTIONS.len());
        if let Some(quad) = chrome.window_word(
            SELECTED_CURSOR_PATTERN,
            (11, 3 + view.system_selection as i32 * 2),
        ) {
            list.quads.push(quad);
        }
    }

    fn draw_system_speed(
        &self,
        view: &CampView,
        chrome: &CampChrome,
        list: &mut DrawList,
        title: &str,
        speed: u16,
    ) {
        self.draw_system_root(view, chrome, list);
        frame(chrome, list, layout::CellRect::new(14, 12, 18, 6));
        draw_text(chrome, &mut list.quads, "FAST 1 2 3 4 5 SLOW", (15, 13));
        if let Some(quad) =
            chrome.window_word(SELECTED_CURSOR_PATTERN, (20 + speed.min(4) as i32 * 2, 15))
        {
            list.quads.push(quad);
        }
        frame(chrome, list, ITEM_MESSAGE);
        draw_text(chrome, &mut list.quads, title, (8, 22));
    }
}

/// A window: its frame, and the start of the quads that belong to it.
pub(super) fn frame(chrome: &CampChrome, list: &mut DrawList, rect: layout::CellRect) {
    list.windows.push((rect, list.quads.len()));
    chrome.push_frame(&mut list.quads, rect);
}

/// `DestroyAllWindows` over what the page drew (`psiv_runtime::WindowTeardown`):
/// the windows the cartridge still has open stay, the closing one is its blank
/// rectangle, and the rest are gone. A page window is the cartridge's when its
/// top-left cell is a stacked window's; the page's own windows that are not
/// (the ITEM list and target windows are native geometry) go when the first
/// window starts to close.
fn close_windows(list: &mut DrawList, teardown: &WindowTeardown, chrome: &CampChrome) {
    let shown = teardown.view();
    if shown.open.len() == teardown.stack().len() {
        return;
    }
    let drawn = |window: &WindowRecord| {
        list.windows
            .iter()
            .any(|(rect, _)| (rect.x, rect.y) == (window.x, window.y))
    };
    let closing = shown
        .closing
        .filter(|(window, _)| drawn(window))
        .map(|(_, rect)| layout::CellRect::new(rect.x, rect.y, rect.width, rect.height));
    let keep = kept_quads(&list.windows, list.quads.len(), &shown.open);
    let mut quads: Vec<Quad> = std::mem::take(&mut list.quads)
        .into_iter()
        .enumerate()
        .filter(|(at, _)| keep.iter().any(|range| range.contains(at)))
        .map(|(_, quad)| quad)
        .collect();
    if let Some(rect) = closing {
        chrome.push_frame(&mut quads, rect);
    }
    list.quads = quads;
    list.windows.clear();
    list.portrait = None;
}

/// The quads of each drawn window whose top-left cell is an open window's.
fn kept_quads(
    windows: &[(layout::CellRect, usize)],
    quad_count: usize,
    open: &[WindowRecord],
) -> Vec<std::ops::Range<usize>> {
    windows
        .iter()
        .enumerate()
        .filter(|(_, (rect, _))| {
            open.iter()
                .any(|window| (window.x, window.y) == (rect.x, rect.y))
        })
        .map(|(at, (_, start))| {
            let end = windows.get(at + 1).map_or(quad_count, |(_, next)| *next);
            *start..end
        })
        .collect()
}

pub(super) fn draw_text(chrome: &CampChrome, quads: &mut Vec<Quad>, text: &str, cell: (i32, i32)) {
    chrome.push_text(quads, text, cell);
}

fn draw_root_options(view: &CampView, chrome: &CampChrome, quads: &mut Vec<Quad>) {
    for (row, text) in ROOT_TEXT[4..11].iter().enumerate() {
        draw_text(chrome, quads, view.root_option_label(row), text.cell);
    }
    draw_selectors(chrome, quads, ROOT_CURSOR_CELL, ROOT_OPTIONS.len());
}

pub(super) fn draw_selectors(
    chrome: &CampChrome,
    quads: &mut Vec<Quad>,
    first_cell: (i32, i32),
    count: usize,
) {
    for row in 0..count {
        if let Some(quad) = chrome.window_word(
            CHILD_CURSOR_PATTERN,
            (first_cell.0, first_cell.1 + row as i32 * 2),
        ) {
            quads.push(quad);
        }
    }
}

fn draw_meseta(chrome: &CampChrome, list: &mut DrawList, money: u32) {
    frame(chrome, list, MESETA);
    draw_text(
        chrome,
        &mut list.quads,
        &format!("{money} MST"),
        ROOT_TEXT[11].cell,
    );
}

fn draw_summary(chrome: &CampChrome, quads: &mut Vec<Quad>, character: &CampCharacter) {
    draw_text(chrome, quads, &character.name, ROOT_TEXT[0].cell);
    draw_level(chrome, quads, character.level, ROOT_TEXT[1].cell);
    draw_status_pair(
        chrome,
        quads,
        "HP: ",
        character.current_hp,
        character.max_hp,
        ROOT_TEXT[2].cell,
    );
    draw_status_pair(
        chrome,
        quads,
        "TP: ",
        character.current_tp,
        character.max_tp,
        ROOT_TEXT[3].cell,
    );
}

#[cfg(test)]
mod tests {
    use super::super::ITEM_LIST;
    use super::layout::CellRect;
    use super::{ITEM_MESSAGE, MESETA, ROOT_MENU, kept_quads};
    use psiv_runtime::WindowRecord;

    fn record(rect: CellRect) -> WindowRecord {
        WindowRecord {
            index: 0,
            x: rect.x,
            y: rect.y,
            width: rect.w,
            height: rect.h,
        }
    }

    /// A page's windows stay while the cartridge's window at their top-left
    /// cell is open; a page window with no such window (the native ITEM
    /// list) and a closed one go, each with the contents drawn after it.
    #[test]
    fn a_window_keeps_its_own_quads_while_its_cartridge_window_is_open() {
        let windows = [
            (ROOT_MENU, 0),
            (MESETA, 10),
            (ITEM_LIST, 14),
            (ITEM_MESSAGE, 30),
        ];
        let open = [record(ROOT_MENU), record(MESETA)];
        assert_eq!(kept_quads(&windows, 40, &open), [0..10, 10..14]);
        // The meseta at another origin is not this window.
        let moved = WindowRecord {
            x: MESETA.x + 1,
            ..record(MESETA)
        };
        let kept = kept_quads(&windows, 40, &[record(ROOT_MENU), moved]);
        assert_eq!((kept.len(), kept.first()), (1, Some(&(0..10))));
        let kept = kept_quads(&windows, 40, &[record(ITEM_MESSAGE)]);
        assert_eq!(
            (kept.len(), kept.first()),
            (1, Some(&(30..40))),
            "the last window runs to the end"
        );
    }
}
