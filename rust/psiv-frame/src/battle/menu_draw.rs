//! Drawing for the command window: the title, the rows and the footer.
//!
//! The compact native menu uses the extracted window/font; its layout is not
//! yet a certified reproduction of the cartridge's character command windows,
//! which are a horizontal five-icon strip (`Battle_CharCommand`, `ps4.asm:2192`,
//! places its cursor at `base + index * 24` pixels). What the window *says*
//! comes from the runtime's `CommandMenuView`; this file only places it.

use psiv_runtime::{CommandMenuView, MenuPage};

use super::Composer;
use crate::Rect;

/// Draws the window and its rows.
pub(super) fn draw(out: &mut Composer, menu: &CommandMenuView) {
    let rows = &menu.rows;
    let page_size = if menu.page == MenuPage::Actions { 5 } else { 4 };
    let rect = Rect {
        x: 96,
        y: 8,
        width: 208,
        height: 48 + 16 * rows.len().min(page_size) as i32,
    };
    out.frame(rect);
    out.text(
        &menu.title,
        Rect {
            x: 104,
            y: 16,
            width: 192,
            height: 8,
        },
    );
    let first = menu.cursor / page_size * page_size;
    for (i, row) in rows.iter().enumerate().skip(first).take(page_size) {
        let y = 32 + (i - first) as i32 * 16;
        let pattern = if i == menu.cursor { 0x6e8 } else { 0x6e7 };
        out.window_word(pattern, Rect::new(104, y, 8, 8));
        let text = format!("{}{}", if row.enabled { "" } else { "-" }, row.label);
        out.text(
            &text,
            Rect {
                x: 120,
                y,
                width: 176,
                height: 8,
            },
        );
    }
    let footer = if rows.len() > page_size {
        format!(
            "PAGE {} OF {} CANCEL: BACK",
            first / page_size + 1,
            rows.len().div_ceil(page_size)
        )
    } else {
        "CANCEL: BACK".into()
    };
    out.text(
        &footer,
        Rect {
            x: 104,
            y: rect.y + rect.height - 16,
            width: 192,
            height: 8,
        },
    );
}
