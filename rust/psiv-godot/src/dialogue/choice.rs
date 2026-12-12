//! The retail yes/no window's art: the menu font its two rows are cut from
//! and `ArtNem_Window` pattern $6E8 as the cursor.
//!
//! The answer rules — up/down edges, Speak on the cursor's row, Cancel as the
//! direct NO — live in `psiv-runtime`'s dialogue choice state, and where the
//! window, its rows and its cursor go is the engine-free draw list's
//! (`psiv_frame::dialogue`). This module only holds the textures.
use crate::pack_assets::PackAssets;
use crate::window_chrome::cut_word;
use godot::classes::ImageTexture;
use godot::prelude::*;
use psiv_data::DialogueSet;
use psiv_frame::dialogue::{CHOICE_CURSOR_PATTERN, MENU_FONT_PNG};

pub(super) struct ChoiceView {
    font: Gd<ImageTexture>,
    cursor: Gd<ImageTexture>,
}

impl ChoiceView {
    pub(super) fn build(assets: &PackAssets, set: &DialogueSet) -> Option<Self> {
        let strip = assets.load_image(&set.window.png)?;
        Some(Self {
            font: assets.load_texture(MENU_FONT_PNG)?,
            cursor: cut_word(&strip, CHOICE_CURSOR_PATTERN, false, false)?,
        })
    }

    pub(super) fn font(&self) -> &Gd<ImageTexture> {
        &self.font
    }

    pub(super) fn cursor(&self) -> &Gd<ImageTexture> {
        &self.cursor
    }
}
