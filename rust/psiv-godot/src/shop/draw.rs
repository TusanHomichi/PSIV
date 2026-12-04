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
        quads.extend(frame(chrome, MONEY));
        draw_text(chrome, &mut quads, &money, centered_money_cell(&money));

        if view.counter.is_inn {
            quads.extend(frame(chrome, PORTRAIT));
            if let Some(texture) = self.portrait.as_ref() {
                portrait = Some((
                    texture.clone(),
                    Rect2::new(Vector2::new(48.0, 56.0), Vector2::new(48.0, 48.0)),
                ));
            }
            if view.page == ShopPage::InnConfirm {
                quads.extend(frame(chrome, INN_CONFIRM));
                draw_yes_no(chrome, &mut quads, view.confirm_selection, (9, 15));
            }
            draw_prompt(chrome, view, &mut quads);
        } else {
            quads.extend(frame(chrome, BUY_SELL_MENU));
            for (row, label) in SHOP_MENU_ROWS.iter().enumerate() {
                draw_text(chrome, &mut quads, label, (8, 15 + row as i32 * 2));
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
    quads.extend(frame(chrome, BUY_LIST));
    if let Some(item) = view.stock.get(view.item_selection) {
        draw_text(chrome, quads, &item.name, (17, 7));
        let price = item.price.to_string();
        draw_text(
            chrome,
            quads,
            &price,
            (32 - price.chars().count() as i32, 7),
        );
        if confirm {
            quads.extend(frame(chrome, BUY_QUANTITY));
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
    quads.extend(frame(chrome, SELL_ITEM));
    draw_text(chrome, quads, &item.name, (21, 3));
    quads.extend(frame(chrome, SELL_PANE));
    if confirm {
        draw_yes_no(chrome, quads, view.confirm_selection, (10, 15));
    } else if let Some(cursor) = chrome.window_word(0x6E8, (8, 14)) {
        quads.push(cursor);
    }
    draw_prompt(chrome, view, quads);
}

fn draw_yes_no(chrome: &CampChrome, quads: &mut Vec<Quad>, selected: usize, text_cell: (i32, i32)) {
    for (row, label) in SHOP_CONFIRM_ROWS.iter().enumerate() {
        draw_text(
            chrome,
            quads,
            label,
            (text_cell.0, text_cell.1 + row as i32 * 2),
        );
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
        quads.extend(frame(chrome, MAIN_MESSAGE));
        draw_text(chrome, quads, &prompt, (4, 21));
    }
}

fn frame(chrome: &CampChrome, rect: CellRect) -> Vec<Quad> {
    chrome.frame_cells(rect.x, rect.y, rect.w, rect.h)
}

/// Shop text, line by line: a space is window word `$680`, every other
/// character the menu font's. The camp's slash word is not the shop's.
fn draw_text(chrome: &CampChrome, quads: &mut Vec<Quad>, text: &str, cell: (i32, i32)) {
    for (row, line) in text.lines().enumerate() {
        for (column, character) in line.chars().enumerate() {
            let at = (cell.0 + column as i32, cell.1 + row as i32);
            if character == ' ' {
                quads.extend(chrome.window_word(0x680, at));
            } else {
                quads.extend(chrome.glyph(character, at));
            }
        }
    }
}

fn centered_money_cell(text: &str) -> (i32, i32) {
    let width = text.chars().count() as i32;
    (2 + ((13 - width).max(0) / 2), 3)
}
