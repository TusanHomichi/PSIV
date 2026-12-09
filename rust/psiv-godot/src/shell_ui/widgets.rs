//! Dynamic controller-glyph prompt bars, section dividers, and focus-safe
//! in-place widget primitives (`SliderWidget`, `TogglePill`, `ChoicePill`, `DescriptionPane`).

use godot::classes::control::{MouseFilter, SizeFlags};
use godot::classes::{ColorRect, Control, HBoxContainer, Label, PanelContainer};
use godot::global::{HorizontalAlignment, JoyButton};
use godot::prelude::*;
use psiv_data::settings::ControllerGlyphs;

use super::theme::{
    BADGE_BG, BORDER_FOCUS, BORDER_GLASS, PILL_OFF_BG, PILL_ON_BG, TEXT_CYAN, TEXT_GOLD,
    TEXT_MUTED, TEXT_SECTION, TEXT_WHITE, TRACK_BG, glass_box, scaled_border_width, scaled_font,
    scaled_radius, styled_label, styled_label_aligned,
};

/// Semantic UI prompt actions displayed in bottom controller/keyboard footers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptAction {
    Confirm,
    Cancel,
    Reset,
    Clear,
    PrevNextTab,
    Adjust,
    Navigate,
    Mods,
    Options,
}

/// Returns the physical Godot joypad face button mapped to a UI prompt action
/// under `glyphs` (honoring Nintendo A/B confirm-cancel placement).
pub(crate) const fn prompt_joy_button(
    glyphs: ControllerGlyphs,
    action: PromptAction,
) -> Option<JoyButton> {
    match (glyphs, action) {
        (ControllerGlyphs::Nintendo, PromptAction::Confirm) => Some(JoyButton::B),
        (ControllerGlyphs::Nintendo, PromptAction::Cancel) => Some(JoyButton::A),
        (_, PromptAction::Confirm) => Some(JoyButton::A),
        (_, PromptAction::Cancel) => Some(JoyButton::B),
        (_, PromptAction::Reset) => Some(JoyButton::Y),
        (_, PromptAction::Clear) => Some(JoyButton::X),
        _ => None,
    }
}

/// Returns the semantic UI prompt action triggered by a physical Godot joypad
/// face button under `glyphs`, matching [`prompt_joy_button`].
pub(crate) const fn joy_button_prompt_action(
    glyphs: ControllerGlyphs,
    button: JoyButton,
) -> Option<PromptAction> {
    match (glyphs, button) {
        (ControllerGlyphs::Nintendo, JoyButton::B) => Some(PromptAction::Confirm),
        (ControllerGlyphs::Nintendo, JoyButton::A) => Some(PromptAction::Cancel),
        (_, JoyButton::A) => Some(PromptAction::Confirm),
        (_, JoyButton::B) => Some(PromptAction::Cancel),
        (_, JoyButton::Y) => Some(PromptAction::Reset),
        (_, JoyButton::X) => Some(PromptAction::Clear),
        _ => None,
    }
}

/// Returns the printed face-button label on `glyphs` for `button`.
pub(crate) const fn joy_face_button_label(
    glyphs: ControllerGlyphs,
    button: JoyButton,
) -> Option<&'static str> {
    match (glyphs, button) {
        (ControllerGlyphs::PlayStation, JoyButton::A) => Some("Cross"),
        (ControllerGlyphs::PlayStation, JoyButton::B) => Some("Circle"),
        (ControllerGlyphs::PlayStation, JoyButton::X) => Some("Square"),
        (ControllerGlyphs::PlayStation, JoyButton::Y) => Some("Triangle"),
        (ControllerGlyphs::Nintendo, JoyButton::A) => Some("B"),
        (ControllerGlyphs::Nintendo, JoyButton::B) => Some("A"),
        (ControllerGlyphs::Nintendo, JoyButton::X) => Some("Y"),
        (ControllerGlyphs::Nintendo, JoyButton::Y) => Some("X"),
        (ControllerGlyphs::Xbox, JoyButton::A) => Some("A"),
        (ControllerGlyphs::Xbox, JoyButton::B) => Some("B"),
        (ControllerGlyphs::Xbox, JoyButton::X) => Some("X"),
        (ControllerGlyphs::Xbox, JoyButton::Y) => Some("Y"),
        _ => None,
    }
}

/// Returns the device-appropriate keycap/button glyph label for `action`.
pub(crate) const fn prompt_keycap(glyphs: ControllerGlyphs, action: PromptAction) -> &'static str {
    if let Some(button) = prompt_joy_button(glyphs, action)
        && let Some(label) = joy_face_button_label(glyphs, button)
    {
        return label;
    }
    match (glyphs, action) {
        (ControllerGlyphs::PlayStation, PromptAction::PrevNextTab) => "L1/R1",
        (ControllerGlyphs::PlayStation, PromptAction::Options) => "Create",
        (ControllerGlyphs::Nintendo, PromptAction::PrevNextTab) => "L/R",
        (ControllerGlyphs::Nintendo, PromptAction::Options) => "Minus",
        (ControllerGlyphs::Xbox, PromptAction::PrevNextTab) => "LB/RB",
        (ControllerGlyphs::Xbox, PromptAction::Options) => "View",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Confirm) => "Enter/Z",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Cancel) => "Esc/X",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Reset) => "R",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Clear) => "Del",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::PrevNextTab) => "Tab",
        (ControllerGlyphs::Auto | ControllerGlyphs::Keyboard, PromptAction::Options) => "F1",
        (_, PromptAction::Adjust) => "Left/Right",
        (_, PromptAction::Navigate) => "D-Pad",
        (_, PromptAction::Mods) => "M",
        // Unreachable: all controller face actions return above via `joy_face_button_label`.
        _ => "",
    }
}

/// Builds a rounded keycap badge (`[Enter/Z]`, `[LB/RB]`, etc.).
pub(crate) fn keycap_badge(text: &str, accent: Color, scale: f32) -> Gd<PanelContainer> {
    let mut cap = PanelContainer::new_alloc();
    cap.set_mouse_filter(MouseFilter::IGNORE);
    cap.add_theme_stylebox_override(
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
    cap.add_child(&styled_label(text, scaled_font(11, scale), accent, false));
    cap
}

/// Builds a horizontal footer strip of keycap badges + concise action labels.
pub(crate) fn build_prompt_footer(
    glyphs: ControllerGlyphs,
    hints: &[(PromptAction, &str)],
    scale: f32,
) -> Gd<HBoxContainer> {
    let mut bar = HBoxContainer::new_alloc();
    bar.add_theme_constant_override("separation", (12.0 * scale).round() as i32);
    for &(action, caption) in hints {
        let mut item = HBoxContainer::new_alloc();
        item.add_theme_constant_override("separation", (5.0 * scale).round() as i32);
        item.add_child(&keycap_badge(
            prompt_keycap(glyphs, action),
            TEXT_GOLD,
            scale,
        ));
        item.add_child(&styled_label_aligned(
            caption,
            scaled_font(12, scale),
            TEXT_MUTED,
            false,
            HorizontalAlignment::LEFT,
        ));
        bar.add_child(&item);
    }
    bar
}

/// Uppercase section header label paired with a subtle 1 px extending hairline.
pub(crate) fn section_header(title: &str, scale: f32) -> Gd<HBoxContainer> {
    let mut row = HBoxContainer::new_alloc();
    row.add_theme_constant_override("separation", (8.0 * scale).round() as i32);
    let text = title.to_ascii_uppercase();
    row.add_child(&styled_label_aligned(
        &text,
        scaled_font(11, scale),
        TEXT_SECTION,
        false,
        HorizontalAlignment::LEFT,
    ));
    let mut line = ColorRect::new_alloc();
    line.set_color(BORDER_GLASS);
    line.set_custom_minimum_size(Vector2::new(0.0, (1.0 * scale).round().clamp(1.0, 2.0)));
    line.set_h_size_flags(SizeFlags::EXPAND_FILL);
    line.set_v_size_flags(SizeFlags::SHRINK_CENTER);
    row.add_child(&line);
    row
}

/// Normalized `0.0..=1.0` fill ratio for an integer bounded slider.
pub(crate) fn slider_fill_ratio(value: u8, min: u8, max: u8) -> f32 {
    if max <= min {
        return 0.0;
    }
    let span = f32::from(max - min);
    let offset = f32::from(value.saturating_sub(min).min(max - min));
    (offset / span).clamp(0.0, 1.0)
}

/// Focus-safe visual horizontal slider bar with filled cyan track and gold thumb.
pub(crate) struct SliderWidget {
    root: Gd<HBoxContainer>,
    fill: Gd<ColorRect>,
    knob: Gd<ColorRect>,
    value_label: Gd<Label>,
    bar_w: f32,
}

impl SliderWidget {
    /// Creates a slider bar with explicit track (`bar_w`) and readout (`value_w`) widths.
    pub(crate) fn create(
        value: u8,
        min: u8,
        max: u8,
        label_text: &str,
        bar_w: f32,
        value_w: f32,
        scale: f32,
    ) -> Self {
        let mut root = HBoxContainer::new_alloc();
        root.add_theme_constant_override("separation", (8.0 * scale).round() as i32);

        let bar_h = 8.0 * scale;
        let mut track = Control::new_alloc();
        track.set_custom_minimum_size(Vector2::new(bar_w, bar_h + 6.0 * scale));
        track.set_v_size_flags(SizeFlags::SHRINK_CENTER);
        track.set_mouse_filter(MouseFilter::IGNORE);

        let mut bg = ColorRect::new_alloc();
        bg.set_position(Vector2::new(0.0, 3.0 * scale));
        bg.set_size(Vector2::new(bar_w, bar_h));
        bg.set_color(TRACK_BG);
        bg.set_mouse_filter(MouseFilter::IGNORE);
        track.add_child(&bg);

        let mut fill = ColorRect::new_alloc();
        fill.set_position(Vector2::new(0.0, 3.0 * scale));
        fill.set_size(Vector2::new(0.0, bar_h));
        fill.set_color(TEXT_CYAN);
        fill.set_mouse_filter(MouseFilter::IGNORE);
        track.add_child(&fill);

        let mut knob = ColorRect::new_alloc();
        knob.set_size(Vector2::new(4.0 * scale, bar_h + 4.0 * scale));
        knob.set_position(Vector2::new(0.0, 1.0 * scale));
        knob.set_color(BORDER_FOCUS);
        knob.set_mouse_filter(MouseFilter::IGNORE);
        track.add_child(&knob);
        root.add_child(&track);

        let mut value_label = styled_label_aligned(
            label_text,
            scaled_font(13, scale),
            TEXT_CYAN,
            false,
            HorizontalAlignment::RIGHT,
        );
        value_label.set_custom_minimum_size(Vector2::new(value_w, 0.0));
        root.add_child(&value_label);

        let mut widget = Self {
            root,
            fill,
            knob,
            value_label,
            bar_w,
        };
        widget.update(value, min, max, label_text);
        widget
    }

    /// Updates slider bar fill and value readout in place without tearing down nodes.
    pub(crate) fn update(&mut self, value: u8, min: u8, max: u8, label_text: &str) {
        let ratio = slider_fill_ratio(value, min, max);
        let fill_w = self.bar_w * ratio;
        let fill_size = self.fill.get_size();
        self.fill.set_size(Vector2::new(fill_w, fill_size.y));

        let knob_size = self.knob.get_size();
        let knob_pos = self.knob.get_position();
        let knob_x = (fill_w - knob_size.x * 0.5).clamp(0.0, (self.bar_w - knob_size.x).max(0.0));
        self.knob.set_position(Vector2::new(knob_x, knob_pos.y));
        self.value_label.set_text(label_text);
    }

    pub(crate) fn root(&self) -> &Gd<HBoxContainer> {
        &self.root
    }
}

/// Rounded ON/OFF status pill usable inside toggle rows without losing sibling button focus.
pub(crate) struct TogglePill {
    panel: Gd<PanelContainer>,
    label: Gd<Label>,
    scale: f32,
}

impl TogglePill {
    pub(crate) fn create(enabled: bool, scale: f32) -> Self {
        let mut panel = PanelContainer::new_alloc();
        panel.set_mouse_filter(MouseFilter::IGNORE);
        let label = styled_label("", scaled_font(11, scale), TEXT_WHITE, false);
        panel.add_child(&label);
        let mut pill = Self {
            panel,
            label,
            scale,
        };
        pill.set_enabled(enabled);
        pill
    }

    /// Updates pill state and tint in place.
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        let bg = if enabled { PILL_ON_BG } else { PILL_OFF_BG };
        let border = if enabled { TEXT_CYAN } else { BORDER_GLASS };
        self.panel.add_theme_stylebox_override(
            "panel",
            &glass_box(bg, border, 1, 10, 10.0 * self.scale, 2.0 * self.scale),
        );
        self.label.set_text(if enabled { "ON" } else { "OFF" });
        self.label
            .add_theme_color_override("font_color", if enabled { TEXT_WHITE } else { TEXT_MUTED });
    }

    pub(crate) fn root(&self) -> &Gd<PanelContainer> {
        &self.panel
    }
}

/// Compact inline choice pill (`‹ Value ›`) updated in place without node teardown.
pub(crate) struct ChoicePill {
    panel: Gd<PanelContainer>,
    label: Gd<Label>,
}

impl ChoicePill {
    pub(crate) fn create(text: &str, scale: f32) -> Self {
        let mut panel = PanelContainer::new_alloc();
        panel.set_mouse_filter(MouseFilter::IGNORE);
        panel.add_theme_stylebox_override(
            "panel",
            &glass_box(BADGE_BG, BORDER_GLASS, 1, 6, 10.0 * scale, 3.0 * scale),
        );
        let label = styled_label("", scaled_font(13, scale), TEXT_CYAN, false);
        panel.add_child(&label);
        let mut pill = Self { panel, label };
        pill.set_text(text);
        pill
    }

    /// Updates choice readout in place.
    pub(crate) fn set_text(&mut self, text: &str) {
        self.label.set_text(text);
    }

    /// Highlights the choice pill in cyan when active (e.g. an active preset).
    pub(crate) fn set_accent(&mut self, active: bool, scale: f32) {
        let bg = if active { PILL_ON_BG } else { BADGE_BG };
        let border = if active { TEXT_CYAN } else { BORDER_GLASS };
        self.panel.add_theme_stylebox_override(
            "panel",
            &glass_box(bg, border, 1, 6, 10.0 * scale, 3.0 * scale),
        );
        self.label
            .add_theme_color_override("font_color", if active { TEXT_WHITE } else { TEXT_CYAN });
    }

    /// Shows or hides the pill without disturbing sibling layout alignment.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        self.panel.set_visible(visible);
    }

    pub(crate) fn root(&self) -> &Gd<PanelContainer> {
        &self.panel
    }
}

/// Translucent footer box displaying the focused/hovered option's description.
pub(crate) struct DescriptionPane {
    panel: Gd<PanelContainer>,
    label: Gd<Label>,
}

impl DescriptionPane {
    pub(crate) fn create(initial_text: &str, scale: f32) -> Self {
        let mut panel = PanelContainer::new_alloc();
        panel.set_h_size_flags(SizeFlags::EXPAND_FILL);
        let mut label = styled_label_aligned(
            "",
            scaled_font(12, scale),
            TEXT_MUTED,
            true,
            HorizontalAlignment::LEFT,
        );
        label.set_h_size_flags(SizeFlags::EXPAND_FILL);
        panel.add_child(&label);
        let mut pane = Self { panel, label };
        pane.apply_scale(scale);
        pane.set_text(initial_text);
        pane
    }

    /// Rescales padding, corner radius, minimum height, and font size in place.
    pub(crate) fn apply_scale(&mut self, scale: f32) {
        self.panel
            .set_custom_minimum_size(Vector2::new(0.0, 42.0 * scale));
        self.panel.add_theme_stylebox_override(
            "panel",
            &glass_box(
                BADGE_BG,
                BORDER_GLASS,
                scaled_border_width(1, scale),
                scaled_radius(6.0, scale),
                12.0 * scale,
                7.0 * scale,
            ),
        );
        self.label
            .add_theme_font_size_override("font_size", scaled_font(12, scale));
        self.label
            .set_custom_minimum_size(Vector2::new(0.0, 28.0 * scale));
    }

    /// Updates the displayed description text in place.
    pub(crate) fn set_text(&mut self, text: &str) {
        self.label.set_text(text);
    }

    pub(crate) fn root(&self) -> &Gd<PanelContainer> {
        &self.panel
    }
}
