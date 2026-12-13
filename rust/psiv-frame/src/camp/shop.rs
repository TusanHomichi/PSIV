//! Shop and inn pages. These are the visible 40x28 cell rectangles
//! after the camera remap in `docs/camp/SHOP_LAYOUT_DECODED.md`. The
//! session owns the prompts, cursors and transactions.

use super::{
    CampChrome, Quad,
    draw::draw_selectors,
    layout::{CellRect, SELECTED_CURSOR_PATTERN},
};
use crate::surface::Sheet;
use psiv_runtime::{SHOP_CONFIRM_ROWS, SHOP_MENU_ROWS, ShopPage, ShopView};
use std::sync::Arc;

const MONEY: CellRect = CellRect::new(2, 2, 13, 3);
const PORTRAIT: CellRect = CellRect::new(6, 7, 6, 6);
const MAIN_MESSAGE: CellRect = CellRect::new(3, 20, 34, 6);
const BUY_SELL_MENU: CellRect = CellRect::new(5, 14, 8, 5);
const BUY_LIST: CellRect = CellRect::new(14, 6, 20, 3);

const SELL_ITEM: CellRect = CellRect::new(18, 2, 14, 3);
const TRADE_CONFIRM: CellRect = CellRect::new(7, 13, 7, 5);
const INN_CONFIRM: CellRect = CellRect::new(6, 14, 7, 5);

impl CampChrome {
    /// Build a window plane from the current counter. A missing portrait
    /// leaves the slot visible. Pass only the
    /// portrait loaded for this counter.
    #[must_use]
    pub fn shop(&self, view: &ShopView, portrait: Option<&Arc<Sheet>>) -> Vec<Quad> {
        let mut quads = Vec::new();
        let money = format!("{} MST", view.money);
        self.push_frame(&mut quads, MONEY);
        // Win_ShopMeseta (ps4.asm:136089-136120) loads WinTiles_Meseta
        // then the last seven cells of Decimal_TenDigits. The suffix stays
        // against the inner right edge as the number of digits changes.
        self.push_shop_text(&mut quads, &money, right_aligned(MONEY, &money));

        // Win_ShopMeseta loads both groups into the same six-cell square
        // (ps4.asm:136125-136150).
        self.push_frame(&mut quads, PORTRAIT);
        if view.counter.is_inn {
            if view.page == ShopPage::InnConfirm {
                self.push_frame(&mut quads, INN_CONFIRM);
                choices(
                    self,
                    &mut quads,
                    &SHOP_CONFIRM_ROWS,
                    view.confirm_selection,
                    (9, 15),
                );
            }
            draw_prompt(self, view, &mut quads);
        } else {
            self.push_frame(&mut quads, BUY_SELL_MENU);
            choices(
                self,
                &mut quads,
                &SHOP_MENU_ROWS,
                view.root_selection,
                (8, 15),
            );
            match view.page {
                ShopPage::BuyList => draw_buy_list(self, view, &mut quads, false),
                ShopPage::BuyConfirm => draw_buy_list(self, view, &mut quads, true),
                ShopPage::SellList => draw_sell_list(self, view, &mut quads, false),
                ShopPage::SellConfirm => draw_sell_list(self, view, &mut quads, true),
                _ => draw_prompt(self, view, &mut quads),
            }
        }
        if let Some(image) = portrait {
            Quad::tile(&mut quads, image, PORTRAIT.pixels());
        }
        quads
    }
}

fn draw_buy_list(chrome: &CampChrome, view: &ShopView, quads: &mut Vec<Quad>, confirm: bool) {
    chrome.push_frame(quads, BUY_LIST);
    if let Some(item) = view.stock.get(view.item_selection) {
        // Win_ShopBuyList lays prices in the last five cells and places
        // the cursor at ($F8,$B8) with the $80 bias (ps4.asm:135100-135130).
        quads.extend(chrome.window_word(SELECTED_CURSOR_PATTERN, (15, 7)));
        chrome.push_shop_text(quads, &item.name, (17, 7));
        let price = item.price.to_string();
        chrome.push_shop_text(quads, &price, right_aligned(BUY_LIST, &price));
        if confirm {
            trade_confirm(chrome, quads, view);
        }
        draw_prompt(chrome, view, quads);
    }
}

fn draw_sell_list(chrome: &CampChrome, view: &ShopView, quads: &mut Vec<Quad>, confirm: bool) {
    let Some(item) = view.items.get(view.item_selection) else {
        draw_prompt(chrome, view, quads);
        return;
    };
    chrome.push_frame(quads, SELL_ITEM);
    // The single displayed inventory row has its own cursor.
    // The first page uses ($118,$98) with the $80 bias (ps4.asm:135379-135384).
    quads.extend(chrome.window_word(SELECTED_CURSOR_PATTERN, (19, 3)));
    chrome.push_shop_text(quads, &item.name, (21, 3));
    if confirm {
        trade_confirm(chrome, quads, view);
    }
    draw_prompt(chrome, view, quads);
}

// Win_ShopBuyConfirm and Win_ShopSellConfirm use the same tile list
// and ($C0,$F0) cursor origin (ps4.asm:135225-135230, 135535-135540).
fn trade_confirm(chrome: &CampChrome, quads: &mut Vec<Quad>, view: &ShopView) {
    chrome.push_frame(quads, TRADE_CONFIRM);
    choices(
        chrome,
        quads,
        &SHOP_CONFIRM_ROWS,
        view.confirm_selection,
        (10, 14),
    );
}

// Win_ShopBuySell and Win_RestConfirm load the hollow selectors on the
// plane before placing the red cursor (ps4.asm:134974-134980, 136324-136329).
fn choices(
    chrome: &CampChrome,
    quads: &mut Vec<Quad>,
    labels: &[&str],
    selected: usize,
    text_cell: (i32, i32),
) {
    draw_selectors(chrome, quads, (text_cell.0 - 2, text_cell.1), labels.len());
    for (row, label) in labels.iter().enumerate() {
        chrome.push_shop_text(quads, label, (text_cell.0, text_cell.1 + row as i32 * 2));
    }
    if let Some(cursor) = chrome.window_word(
        SELECTED_CURSOR_PATTERN,
        (text_cell.0 - 2, text_cell.1 + selected as i32 * 2),
    ) {
        quads.push(cursor);
    }
}

/// The page's message window, when the page has one.
fn draw_prompt(chrome: &CampChrome, view: &ShopView, quads: &mut Vec<Quad>) {
    if let Some(prompt) = view.prompt() {
        chrome.push_frame(quads, MAIN_MESSAGE);
        chrome.push_shop_text(quads, &prompt, (4, 21));
    }
}

fn right_aligned(frame: CellRect, text: &str) -> (i32, i32) {
    let width = text.chars().count() as i32;
    (frame.x + (frame.w - width - 1).max(0), frame.y + 1)
}
