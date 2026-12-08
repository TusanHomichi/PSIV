//! Unified 2026 Algo-inspired remaster shell UI component kit.
//!
//! Owns glassmorphism themes, layout geometry, 2-pass Kawase frosted-glass
//! backdrops, eased transitions, controller-aware footer prompts, focus-safe
//! controls, and corner toast notifications. Zero game rules live here.

pub(crate) mod anim;
pub(crate) mod backdrop;
pub(crate) mod sfx;
pub(crate) mod theme;
pub(crate) mod toast;
pub(crate) mod widgets;

#[cfg(test)]
mod tests;

/// Presentation post-processing `CanvasLayer` z-order (under shell overlays).
pub(crate) const LAYER_POST_PROCESS: i32 = 90;
/// Title mods banner and overlay `CanvasLayer` z-order.
pub(crate) const LAYER_TITLE_MODS: i32 = 100;
/// Live Options (`F1` / Select) `CanvasLayer` z-order.
pub(crate) const LAYER_OPTIONS: i32 = 110;
/// Corner toast notification `CanvasLayer` z-order.
pub(crate) const LAYER_TOAST: i32 = 115;

pub(crate) use anim::PanelTransition;
pub(crate) use backdrop::{BlurBackdrop, SetupBackdrop};
pub(crate) use sfx::{UiChime, build_wav_stream, chime_gain_pct};
pub(crate) use theme::{
    BORDER_FOCUS, BORDER_GLASS, OverlayBounds, PILL_OFF_BG, TEXT_BODY, TEXT_CYAN, TEXT_ERROR,
    TEXT_GOLD, TEXT_GREEN, TEXT_MUTED, TEXT_WHITE, TRACK_BG, apply_row_card_style,
    apply_window_style, clear_children, compact_card, divider, glass_window, progress_bar,
    scaled_font, style_compact_button, style_primary_button, style_tab_button, styled_label,
    styled_label_aligned, ui_scale_factor,
};
pub(crate) use toast::{ToastLayer, ToastTone};
pub(crate) use widgets::{
    ChoicePill, DescriptionPane, PromptAction, SliderWidget, TogglePill, build_prompt_footer,
    keycap_badge, section_header,
};
