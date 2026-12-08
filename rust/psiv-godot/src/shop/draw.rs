//! Shop and inn page builders: one window layout per mode.
//!
//! Every rectangle here is the retail decode in `layout`; this module only
//! decides which windows the current page shows. Every word it draws is the
//! runtime's: [`ShopView::prompt`] and the window rows it exports.

use godot::classes::ImageTexture;
use godot::prelude::*;

use super::layout::{
    BUY_LIST, BUY_QUANTITY, BUY_SELL_MENU, CellRect, INN_CONFIRM, MAIN_MESSAGE, MONEY, PORTRAIT,
    SELL_ITEM, SELL_PANE,
};
use crate::camp::chrome::{CampChrome, Quad};
use psiv_runtime::{SHOP_CONFIRM_ROWS, SHOP_MENU_ROWS, ShopPage, ShopView};

use super::ShopWindow;

pub(super) type ShopDrawList = (Vec<Quad>, Option<(Gd<ImageTexture>, Rect2)>);

impl ShopWindow {
    pub(super) fn draw_list(&self) -> Option<ShopDrawList> {
        let chrome = self.chrome.as_ref()?;
        let view = self.view.as_ref()?;
        let mut quads = Vec::new();
        let mut portrait = None;
        let money = format!("{} MST", view.money);
        frame(chrome, &mut quads, MONEY);
        chrome.push_shop_text(&mut quads, &money, centered_money_cell(&money));

        if view.counter.is_inn {
            frame(chrome, &mut quads, PORTRAIT);
            if let Some(texture) = self.portrait.as_ref() {
                portrait = Some((
                    texture.clone(),
                    Rect2::new(Vector2::new(48.0, 56.0), Vector2::new(48.0, 48.0)),
                ));
            }
            if view.page == ShopPage::InnConfirm {
                frame(chrome, &mut quads, INN_CONFIRM);
                draw_yes_no(chrome, &mut quads, view.confirm_selection, (9, 15));
            }
            draw_prompt(chrome, view, &mut quads);
        } else {
            frame(chrome, &mut quads, BUY_SELL_MENU);
            for (row, label) in SHOP_MENU_ROWS.iter().enumerate() {
                chrome.push_shop_text(&mut quads, label, (8, 15 + row as i32 * 2));
            }
            let cursor_y = 15 + (view.root_selection as i32 * 2);
            if let Some(cursor) = chrome.window_word(0x6E8, (6, cursor_y)) {
                quads.push(cursor);
            }
            match view.page {
                ShopPage::BuyList => draw_buy_list(chrome, view, &mut quads, false),
                ShopPage::BuyConfirm => draw_buy_list(chrome, view, &mut quads, true),
                ShopPage::SellList => draw_sell_list(chrome, view, &mut quads, false),
                ShopPage::SellConfirm => draw_sell_list(chrome, view, &mut quads, true),
                _ => draw_prompt(chrome, view, &mut quads),
            }
        }
        Some((quads, portrait))
    }
}

fn draw_buy_list(chrome: &CampChrome, view: &ShopView, quads: &mut Vec<Quad>, confirm: bool) {
    frame(chrome, quads, BUY_LIST);
    if let Some(item) = view.stock.get(view.item_selection) {
        chrome.push_shop_text(quads, &item.name, (17, 7));
        let price = item.price.to_string();
        chrome.push_shop_text(quads, &price, (32 - price.chars().count() as i32, 7));
        if confirm {
            frame(chrome, quads, BUY_QUANTITY);
            draw_yes_no(chrome, quads, view.confirm_selection, (9, 15));
        }
        draw_prompt(chrome, view, quads);
    }
}

fn draw_sell_list(chrome: &CampChrome, view: &ShopView, quads: &mut Vec<Quad>, confirm: bool) {
    let Some(item) = view.items.get(view.item_selection) else {
        draw_prompt(chrome, view, quads);
        return;
    };
    frame(chrome, quads, SELL_ITEM);
    chrome.push_shop_text(quads, &item.name, (21, 3));
    frame(chrome, quads, SELL_PANE);
    if confirm {
        draw_yes_no(chrome, quads, view.confirm_selection, (10, 15));
    } else if let Some(cursor) = chrome.window_word(0x6E8, (8, 14)) {
        quads.push(cursor);
    }
    draw_prompt(chrome, view, quads);
}

fn draw_yes_no(chrome: &CampChrome, quads: &mut Vec<Quad>, selected: usize, text_cell: (i32, i32)) {
    for (row, label) in SHOP_CONFIRM_ROWS.iter().enumerate() {
        chrome.push_shop_text(quads, label, (text_cell.0, text_cell.1 + row as i32 * 2));
    }
    if let Some(cursor) =
        chrome.window_word(0x6E8, (text_cell.0 - 2, text_cell.1 + selected as i32 * 2))
    {
        quads.push(cursor);
    }
}

/// The page's message window, when the page has one.
fn draw_prompt(chrome: &CampChrome, view: &ShopView, quads: &mut Vec<Quad>) {
    if let Some(prompt) = view.prompt() {
        frame(chrome, quads, MAIN_MESSAGE);
        chrome.push_shop_text(quads, &prompt, (4, 21));
    }
}

fn frame(chrome: &CampChrome, quads: &mut Vec<Quad>, rect: CellRect) {
    chrome.push_frame_cells(quads, rect.x, rect.y, rect.w, rect.h);
}

fn centered_money_cell(text: &str) -> (i32, i32) {
    let width = text.chars().count() as i32;
    (2 + ((13 - width).max(0) / 2), 3)
}
