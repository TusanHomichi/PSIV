//! Responsive layout scaling, static chrome rescaling, and cached `StyleBoxFlat`
//! primitives for `OptionsOverlay`.

use godot::classes::control::SizeFlags;
use godot::classes::{Button, HBoxContainer, Label, PanelContainer, StyleBoxFlat, VBoxContainer};
use godot::prelude::*;

use crate::shell_ui::theme::{
    BADGE_BG, BORDER_SUBTLE, GLASS_SURFACE, GLASS_SURFACE_DEEP, GLASS_SURFACE_DISABLED,
    GLASS_SURFACE_FOCUS, glass_box, scaled_border_width, scaled_radius,
    style_primary_button_scaled,
};
use crate::shell_ui::{
    BORDER_FOCUS, BORDER_GLASS, DescriptionPane, TEXT_CYAN, TEXT_GOLD, TEXT_MUTED, TEXT_WHITE,
    scaled_font,
};

/// Computes an effective scale factor for Options chrome and rows so narrow
/// viewports or side drawers never overflow horizontally while 4K scales cleanly.
pub(crate) fn effective_row_scale(scale: f32, is_drawer: bool, panel_w: f32) -> f32 {
    if is_drawer {
        scale.min((panel_w / 490.0).max(0.85))
    } else {
        scale.min((panel_w / 620.0).max(0.80))
    }
}

/// Static chrome node handles for `OptionsOverlay` rescaled in place whenever
/// `ui_scale_pct` or viewport size changes.
#[derive(Default)]
pub(crate) struct OptionsChrome {
    pub(crate) root_col: Option<Gd<VBoxContainer>>,
    pub(crate) header_row: Option<Gd<HBoxContainer>>,
    pub(crate) title_label: Option<Gd<Label>>,
    pub(crate) live_preview_badge: Option<Gd<PanelContainer>>,
    pub(crate) live_preview_label: Option<Gd<Label>>,
    pub(crate) footer_box: Option<Gd<HBoxContainer>>,
    pub(crate) reset_tab_button: Option<Gd<Button>>,
    pub(crate) last_scale_milli: u32,
}

impl OptionsChrome {
    pub(crate) fn apply_scale(
        &mut self,
        scale: f32,
        tabs_box: Option<&mut Gd<HBoxContainer>>,
        rows_box: Option<&mut Gd<VBoxContainer>>,
        desc_pane: Option<&mut DescriptionPane>,
        status_label: Option<&mut Gd<Label>>,
        close_button: Option<&mut Gd<Button>>,
    ) {
        let key = (scale.max(0.0) * 1000.0).round() as u32;
        if self.last_scale_milli == key {
            return;
        }
        self.last_scale_milli = key;
        if let Some(col) = self.root_col.as_mut() {
            col.add_theme_constant_override("separation", (8.0 * scale).round() as i32);
        }
        if let Some(hdr) = self.header_row.as_mut() {
            hdr.add_theme_constant_override("separation", (10.0 * scale).round() as i32);
        }
        if let Some(title) = self.title_label.as_mut() {
            title.add_theme_font_size_override("font_size", scaled_font(20, scale));
        }
        if let Some(badge) = self.live_preview_badge.as_mut() {
            badge.add_theme_stylebox_override(
                "panel",
                &glass_box(
                    BADGE_BG,
                    BORDER_GLASS,
                    scaled_border_width(1, scale),
                    scaled_radius(4.0, scale),
                    6.0 * scale,
                    2.0 * scale,
                ),
            );
        }
        if let Some(lbl) = self.live_preview_label.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(11, scale));
        }
        if let Some(tabs) = tabs_box {
            tabs.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
        }
        if let Some(rows) = rows_box {
            rows.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
        }
        if let Some(desc) = desc_pane {
            desc.apply_scale(scale);
        }
        if let Some(status) = status_label {
            status.add_theme_font_size_override("font_size", scaled_font(12, scale));
        }
        if let Some(footer) = self.footer_box.as_mut() {
            footer.add_theme_constant_override("separation", (8.0 * scale).round() as i32);
        }
        if let Some(reset) = self.reset_tab_button.as_mut() {
            style_primary_button_scaled(reset, scale);
        }
        if let Some(close) = close_button {
            style_primary_button_scaled(close, scale);
            close.set_h_size_flags(SizeFlags::EXPAND_FILL);
        }
    }
}

/// Quantized layout key controlling invalidation of [`OptionsStyleCache`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StyleCacheKey {
    scale_milli: u32,
    is_drawer: bool,
}

impl StyleCacheKey {
    pub(crate) fn from_layout(eff_scale: f32, is_drawer: bool) -> Self {
        Self {
            scale_milli: (eff_scale.max(0.0) * 1000.0).round() as u32,
            is_drawer,
        }
    }

    pub(crate) fn row_padding(self) -> (f32, f32) {
        let eff_scale = self.scale_milli as f32 / 1000.0;
        let pad_x = (if self.is_drawer { 9.0 } else { 12.0 }) * eff_scale;
        let pad_y = (if self.is_drawer { 5.0 } else { 6.0 }) * eff_scale;
        (pad_x, pad_y)
    }
}

/// Visual state of a compact/binding button inside Options rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BindingButtonState {
    Normal,
    Focused,
    Listening,
    Modified,
}

impl BindingButtonState {
    pub(crate) const fn resolve(
        is_listening: bool,
        is_slot_focused: bool,
        is_modified: bool,
    ) -> Self {
        if is_listening {
            Self::Listening
        } else if is_slot_focused {
            Self::Focused
        } else if is_modified {
            Self::Modified
        } else {
            Self::Normal
        }
    }
}

struct CachedStyleBoxes {
    row_normal: Gd<StyleBoxFlat>,
    row_focused: Gd<StyleBoxFlat>,
    tab_active: Gd<StyleBoxFlat>,
    tab_inactive: Gd<StyleBoxFlat>,
    tab_font_px: i32,
    btn_normal: Gd<StyleBoxFlat>,
    btn_focused: Gd<StyleBoxFlat>,
    btn_listening: Gd<StyleBoxFlat>,
    btn_modified: Gd<StyleBoxFlat>,
    btn_pressed: Gd<StyleBoxFlat>,
    btn_disabled: Gd<StyleBoxFlat>,
}

/// Reusable `StyleBoxFlat` cache for `OptionsOverlay`, invalidated only when
/// `ui_scale` or drawer/modal padding changes, and cleared on shutdown/exit.
#[derive(Default)]
pub(crate) struct OptionsStyleCache {
    key: Option<StyleCacheKey>,
    generation: u64,
    boxes: Option<CachedStyleBoxes>,
}

impl OptionsStyleCache {
    pub(crate) const fn new() -> Self {
        Self {
            key: None,
            generation: 0,
            boxes: None,
        }
    }

    pub(crate) const fn generation(&self) -> u64 {
        self.generation
    }

    /// Ensures cached styleboxes match `(eff_scale, is_drawer)`, rebuilding only
    /// when invalidated. Returns `true` if rebuilt.
    pub(crate) fn ensure_for(&mut self, eff_scale: f32, is_drawer: bool) -> bool {
        let next_key = StyleCacheKey::from_layout(eff_scale, is_drawer);
        if self.key == Some(next_key) && self.boxes.is_some() {
            return false;
        }
        let (pad_x, pad_y) = next_key.row_padding();
        let bw1 = scaled_border_width(1, eff_scale);
        let bw2 = scaled_border_width(2, eff_scale);
        let radius = scaled_radius(6.0, eff_scale);
        let tab_px = 12.0 * eff_scale;
        let tab_py = 6.0 * eff_scale;
        let btn_px = 12.0 * eff_scale;
        let btn_py = 5.0 * eff_scale;
        self.boxes = Some(CachedStyleBoxes {
            row_normal: glass_box(GLASS_SURFACE, BORDER_GLASS, bw1, radius, pad_x, pad_y),
            row_focused: glass_box(GLASS_SURFACE_FOCUS, BORDER_FOCUS, bw2, radius, pad_x, pad_y),
            tab_active: glass_box(
                GLASS_SURFACE_FOCUS,
                BORDER_FOCUS,
                bw1,
                radius,
                tab_px,
                tab_py,
            ),
            tab_inactive: glass_box(GLASS_SURFACE, BORDER_GLASS, bw1, radius, tab_px, tab_py),
            tab_font_px: scaled_font(15, eff_scale),
            btn_normal: glass_box(
                GLASS_SURFACE_DEEP,
                BORDER_GLASS,
                bw1,
                radius,
                btn_px,
                btn_py,
            ),
            btn_focused: glass_box(
                GLASS_SURFACE_FOCUS,
                BORDER_FOCUS,
                bw1,
                radius,
                btn_px,
                btn_py,
            ),
            btn_listening: glass_box(
                GLASS_SURFACE_FOCUS,
                BORDER_FOCUS,
                bw2,
                radius,
                btn_px,
                btn_py,
            ),
            btn_modified: glass_box(GLASS_SURFACE_DEEP, TEXT_GOLD, bw1, radius, btn_px, btn_py),
            btn_pressed: glass_box(GLASS_SURFACE_DEEP, TEXT_CYAN, bw1, radius, btn_px, btn_py),
            btn_disabled: glass_box(
                GLASS_SURFACE_DISABLED,
                BORDER_SUBTLE,
                bw1,
                radius,
                btn_px,
                btn_py,
            ),
        });
        self.key = Some(next_key);
        self.generation = self.generation.wrapping_add(1);
        true
    }

    /// Releases all cached Godot `StyleBoxFlat` resources cleanly on exit.
    pub(crate) fn clear(&mut self) {
        self.boxes = None;
        self.key = None;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn apply_row_card(&self, panel: &mut Gd<PanelContainer>, focused: bool) {
        let Some(boxes) = self.boxes.as_ref() else {
            return;
        };
        let style = if focused {
            &boxes.row_focused
        } else {
            &boxes.row_normal
        };
        panel.add_theme_stylebox_override("panel", style);
    }

    pub(crate) fn apply_tab_button(&self, button: &mut Gd<Button>, active: bool) {
        let Some(boxes) = self.boxes.as_ref() else {
            crate::shell_ui::style_tab_button(button, active, 1.0);
            return;
        };
        button.set_h_size_flags(SizeFlags::EXPAND_FILL);
        button.add_theme_font_size_override("font_size", boxes.tab_font_px);
        let normal = if active {
            &boxes.tab_active
        } else {
            &boxes.tab_inactive
        };
        button.add_theme_stylebox_override("normal", normal);
        button.add_theme_stylebox_override("hover", &boxes.tab_active);
        button.add_theme_stylebox_override("focus", &boxes.tab_active);
        button.add_theme_stylebox_override("pressed", &boxes.tab_active);
        button.add_theme_color_override("font_color", if active { TEXT_GOLD } else { TEXT_MUTED });
        button.add_theme_color_override("font_hover_color", TEXT_GOLD);
        button.add_theme_color_override("font_focus_color", TEXT_GOLD);
        button.add_theme_color_override("font_pressed_color", TEXT_CYAN);
    }

    pub(crate) fn apply_compact_button(
        &self,
        button: &mut Gd<Button>,
        state: BindingButtonState,
        font_px: Option<i32>,
    ) {
        let Some(boxes) = self.boxes.as_ref() else {
            return;
        };
        button.set_h_size_flags(SizeFlags::SHRINK_CENTER);
        if let Some(px) = font_px {
            button.add_theme_font_size_override("font_size", px);
        }
        let (normal, font_color) = match state {
            BindingButtonState::Normal => (&boxes.btn_normal, TEXT_WHITE),
            BindingButtonState::Focused => (&boxes.btn_focused, TEXT_CYAN),
            BindingButtonState::Listening => (&boxes.btn_listening, TEXT_GOLD),
            BindingButtonState::Modified => (&boxes.btn_modified, TEXT_GOLD),
        };
        button.add_theme_stylebox_override("normal", normal);
        button.add_theme_stylebox_override("hover", &boxes.btn_focused);
        button.add_theme_stylebox_override("focus", &boxes.btn_focused);
        button.add_theme_stylebox_override("pressed", &boxes.btn_pressed);
        button.add_theme_stylebox_override("disabled", &boxes.btn_disabled);
        button.add_theme_color_override("font_color", font_color);
        button.add_theme_color_override("font_hover_color", TEXT_GOLD);
        button.add_theme_color_override("font_focus_color", TEXT_GOLD);
        button.add_theme_color_override("font_pressed_color", TEXT_CYAN);
        button.add_theme_color_override("font_disabled_color", TEXT_MUTED);
    }
}
