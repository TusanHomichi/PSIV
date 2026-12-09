//! Sleek Slate-Indigo Glass theme palette, responsive scaling geometry, and
//! `StyleBoxFlat` builders for shell overlays.

use godot::builtin::Side;
use godot::classes::control::SizeFlags;
use godot::classes::text_server::AutowrapMode;
use godot::classes::{Button, ColorRect, Label, Node, PanelContainer, ProgressBar, StyleBoxFlat};
use godot::global::HorizontalAlignment;
use godot::prelude::*;

pub(crate) const GLASS_PANEL_BG: Color = Color::from_rgba(0.055, 0.085, 0.165, 0.86);
pub(crate) const GLASS_DRAWER_BG: Color = Color::from_rgba(0.055, 0.085, 0.165, 0.72);
pub(crate) const GLASS_SURFACE: Color = Color::from_rgba(0.085, 0.13, 0.23, 0.78);
pub(crate) const GLASS_SURFACE_FOCUS: Color = Color::from_rgba(0.125, 0.20, 0.35, 0.94);
pub(crate) const GLASS_SURFACE_DEEP: Color = Color::from_rgba(0.04, 0.065, 0.135, 0.90);
pub(crate) const GLASS_SURFACE_DISABLED: Color = Color::from_rgba(0.065, 0.09, 0.16, 0.65);
pub(crate) const SCRIM_MODAL: Color = Color::from_rgba(0.03, 0.05, 0.11, 0.50);
pub(crate) const SCRIM_DRAWER: Color = Color::from_rgba(0.03, 0.06, 0.13, 0.34);

pub(crate) const BORDER_GLASS: Color = Color::from_rgba(0.58, 0.75, 0.96, 0.45);
pub(crate) const BORDER_SUBTLE: Color = Color::from_rgba(0.58, 0.75, 0.96, 0.24);
pub(crate) const BORDER_FOCUS: Color = Color::from_rgba(0.97, 0.79, 0.28, 0.96);
pub(crate) const DIVIDER_COLOR: Color = Color::from_rgba(0.58, 0.75, 0.96, 0.32);

pub(crate) const TEXT_GOLD: Color = Color::from_rgb(0.97, 0.79, 0.28);
pub(crate) const TEXT_CYAN: Color = Color::from_rgb(0.30, 0.92, 0.85);
pub(crate) const TEXT_SECTION: Color = Color::from_rgb(0.55, 0.72, 0.94);
pub(crate) const TEXT_WHITE: Color = Color::from_rgb(0.95, 0.97, 1.0);
pub(crate) const TEXT_BODY: Color = Color::from_rgb(0.86, 0.91, 0.98);
pub(crate) const TEXT_MUTED: Color = Color::from_rgb(0.64, 0.75, 0.90);
pub(crate) const TEXT_SHADOW: Color = Color::from_rgba(0.0, 0.02, 0.08, 0.85);
pub(crate) const TEXT_ERROR: Color = Color::from_rgb(1.0, 0.52, 0.50);
pub(crate) const TEXT_GREEN: Color = Color::from_rgb(0.36, 0.92, 0.64);

pub(crate) const TRACK_BG: Color = Color::from_rgb(0.09, 0.14, 0.24);
pub(crate) const PILL_ON_BG: Color = Color::from_rgb(0.15, 0.66, 0.60);
pub(crate) const PILL_OFF_BG: Color = Color::from_rgb(0.15, 0.19, 0.28);
pub(crate) const BADGE_BG: Color = Color::from_rgba(0.09, 0.13, 0.23, 0.92);

/// Responsive scale factor from viewport height (`448` -> `0.85`, `640..=900` -> `1.0`,
/// `1080` -> `1.20`, `2160` -> `2.00`, capped at `2.25` base) multiplied by the user's
/// `ui_scale_pct` preference (`100` / `125` / `150`), clamped cleanly to `0.85..=2.75`.
pub(crate) fn ui_scale_factor(viewport_h: f32, ui_scale_pct: u8) -> f32 {
    let base = if viewport_h < 640.0 {
        (0.85 + ((viewport_h - 448.0).max(0.0) / 192.0) * 0.15).clamp(0.85, 1.0)
    } else if viewport_h <= 900.0 {
        1.0
    } else if viewport_h <= 1080.0 {
        1.0 + ((viewport_h - 900.0) / 180.0) * 0.20
    } else {
        (1.20 + ((viewport_h - 1080.0) / 1080.0) * 0.80).min(2.25)
    };
    let user_mul = f32::from(ui_scale_pct.clamp(100, 150)) / 100.0;
    (base * user_mul).clamp(0.85, 2.75)
}

/// Scales a base pixel font size smoothly with `scale`, keeping at least `10 px`.
pub(crate) fn scaled_font(base_px: i32, scale: f32) -> i32 {
    ((base_px as f32) * scale).round().max(10.0) as i32
}

/// Scales a corner radius smoothly with `scale`.
pub(crate) fn scaled_radius(base_px: f32, scale: f32) -> i32 {
    (base_px * scale).round().clamp(2.0, base_px * 2.5) as i32
}

/// Scales a border thickness smoothly for HiDPI viewports (2x at 4K scale).
pub(crate) fn scaled_border_width(base_px: i32, scale: f32) -> i32 {
    if base_px <= 0 {
        0
    } else if scale >= 1.75 {
        base_px.saturating_mul(2)
    } else {
        base_px
    }
}

/// Computes the Experiment C–validated **38%** side drawer width across small
/// windows through 4K (`460..=1520 px`), always preserving at least `160 px`
/// of unblurred playfield.
pub(crate) fn drawer_width_px(viewport_w: f32) -> f32 {
    let target = (viewport_w * 0.38).round().clamp(460.0, 1520.0);
    let max_fit = (viewport_w - 160.0).max(320.0);
    target.min(max_fit)
}

/// Resolved blur region, panel frame bounds, and glass colors for modal vs drawer overlays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayBounds {
    pub(crate) blur_rect: Rect2,
    pub(crate) panel_rect: Rect2,
    pub(crate) scrim_tint: Color,
    pub(crate) panel_bg: Color,
}

impl OverlayBounds {
    /// Computes responsive modal or 38% left side-drawer geometry for `viewport`.
    pub(crate) fn for_viewport(viewport: Vector2, is_drawer: bool) -> Self {
        let vw = viewport.x.max(320.0);
        let vh = viewport.y.max(240.0);
        if is_drawer {
            let w = drawer_width_px(vw);
            let rect = Rect2::new(Vector2::ZERO, Vector2::new(w, vh));
            return Self {
                blur_rect: rect,
                panel_rect: rect,
                scrim_tint: SCRIM_DRAWER,
                panel_bg: GLASS_DRAWER_BG,
            };
        }
        let margin = (vw.min(vh) * 0.04).clamp(16.0, 48.0);
        let max_w = (vw - margin * 2.0).max(280.0);
        let max_h = (vh - margin * 2.0).max(220.0);
        let w = (vw * 0.68).round().clamp(640.0, 2200.0).min(max_w);
        let h = (vh * 0.80).round().clamp(500.0, 1680.0).min(max_h);
        Self {
            blur_rect: Rect2::new(Vector2::ZERO, Vector2::new(vw, vh)),
            panel_rect: Rect2::new(
                Vector2::new((vw - w) * 0.5, (vh - h) * 0.5),
                Vector2::new(w, h),
            ),
            scrim_tint: SCRIM_MODAL,
            panel_bg: GLASS_PANEL_BG,
        }
    }
}

/// Builds a smooth anti-aliased `StyleBoxFlat` with consistent margins and border radius.
pub(crate) fn glass_box(
    bg: Color,
    border: Color,
    border_width: i32,
    corner_radius: i32,
    pad_x: f32,
    pad_y: f32,
) -> Gd<StyleBoxFlat> {
    let mut style = StyleBoxFlat::new_gd();
    style.set_bg_color(bg);
    style.set_border_color(border);
    style.set_border_width_all(border_width);
    style.set_corner_radius_all(corner_radius);
    style.set_corner_detail(4);
    style.set_anti_aliased(true);
    style.set_content_margin(Side::LEFT, pad_x);
    style.set_content_margin(Side::RIGHT, pad_x);
    style.set_content_margin(Side::TOP, pad_y);
    style.set_content_margin(Side::BOTTOM, pad_y);
    style
}

/// Wraps `content` in a translucent rounded Slate-Indigo Glass card with a soft shadow.
pub(crate) fn glass_window<T: Inherits<Node>>(
    content: &Gd<T>,
    pad_x: f32,
    pad_y: f32,
) -> Gd<PanelContainer> {
    let mut panel = PanelContainer::new_alloc();
    let mut style = glass_box(GLASS_PANEL_BG, BORDER_GLASS, 1, 10, pad_x, pad_y);
    style.set_shadow_size(12);
    style.set_shadow_color(Color::from_rgba(0.0, 0.01, 0.05, 0.45));
    style.set_shadow_offset(Vector2::new(0.0, 4.0));
    panel.add_theme_stylebox_override("panel", &style);
    panel.add_child(content);
    panel
}

/// Applies centered modal or full-height left drawer glass window styling in place.
pub(crate) fn apply_window_style(
    panel: &mut Gd<PanelContainer>,
    is_drawer: bool,
    pad_x: f32,
    pad_y: f32,
    scale: f32,
) {
    let bw = scaled_border_width(1, scale);
    let mut style = if is_drawer {
        let mut s = glass_box(GLASS_DRAWER_BG, BORDER_GLASS, 0, 0, pad_x, pad_y);
        s.set_border_width(Side::RIGHT, bw);
        s.set_shadow_size((14.0 * scale).round().clamp(8.0, 28.0) as i32);
        s.set_shadow_offset(Vector2::new((6.0 * scale).round(), 0.0));
        s
    } else {
        let radius = scaled_radius(10.0, scale);
        let mut s = glass_box(GLASS_PANEL_BG, BORDER_GLASS, bw, radius, pad_x, pad_y);
        s.set_shadow_size((12.0 * scale).round().clamp(6.0, 24.0) as i32);
        s.set_shadow_offset(Vector2::new(0.0, (4.0 * scale).round()));
        s
    };
    style.set_shadow_color(Color::from_rgba(0.0, 0.01, 0.05, 0.45));
    panel.add_theme_stylebox_override("panel", &style);
}

/// Applies focused (`BORDER_FOCUS`) or resting (`BORDER_GLASS`) card styling to an option row.
pub(crate) fn apply_row_card_style(
    panel: &mut Gd<PanelContainer>,
    focused: bool,
    pad_x: f32,
    pad_y: f32,
    scale: f32,
) {
    let radius = scaled_radius(6.0, scale);
    let style = if focused {
        glass_box(
            GLASS_SURFACE_FOCUS,
            BORDER_FOCUS,
            scaled_border_width(2, scale),
            radius,
            pad_x,
            pad_y,
        )
    } else {
        glass_box(
            GLASS_SURFACE,
            BORDER_GLASS,
            scaled_border_width(1, scale),
            radius,
            pad_x,
            pad_y,
        )
    };
    panel.add_theme_stylebox_override("panel", &style);
}

/// Wraps `content` in a compact translucent card for option rows, HUD badges, and toasts.
pub(crate) fn compact_card<T: Inherits<Node>>(
    content: &Gd<T>,
    pad_x: f32,
    pad_y: f32,
    border: Color,
) -> Gd<PanelContainer> {
    let mut panel = PanelContainer::new_alloc();
    panel.add_theme_stylebox_override(
        "panel",
        &glass_box(GLASS_SURFACE, border, 1, 6, pad_x, pad_y),
    );
    panel.add_child(content);
    panel
}

/// Crisp 1 px hairline divider matching the glass border palette.
pub(crate) fn divider() -> Gd<ColorRect> {
    let mut line = ColorRect::new_alloc();
    line.set_color(DIVIDER_COLOR);
    line.set_custom_minimum_size(Vector2::new(0.0, 1.0));
    line.set_h_size_flags(SizeFlags::EXPAND_FILL);
    line
}

/// Centered shadowed label in the shell typography.
pub(crate) fn styled_label(text: &str, size: i32, color: Color, wrap: bool) -> Gd<Label> {
    styled_label_aligned(text, size, color, wrap, HorizontalAlignment::CENTER)
}

/// Explicitly aligned shadowed label in the shell typography.
pub(crate) fn styled_label_aligned(
    text: &str,
    size: i32,
    color: Color,
    wrap: bool,
    align: HorizontalAlignment,
) -> Gd<Label> {
    let mut label = Label::new_alloc();
    label.set_text(text);
    label.set_autowrap_mode(if wrap {
        AutowrapMode::WORD_SMART
    } else {
        AutowrapMode::OFF
    });
    label.set_horizontal_alignment(align);
    label.add_theme_font_size_override("font_size", size);
    label.add_theme_color_override("font_color", color);
    label.add_theme_color_override("font_shadow_color", TEXT_SHADOW);
    label.add_theme_constant_override("shadow_offset_x", 1);
    label.add_theme_constant_override("shadow_offset_y", 1);
    label
}

fn apply_button_styles(
    button: &mut Gd<Button>,
    font_size: i32,
    border_width: i32,
    radius: i32,
    pad_x: f32,
    pad_y: f32,
) {
    button.add_theme_font_size_override("font_size", font_size);
    let normal = glass_box(
        GLASS_SURFACE_DEEP,
        BORDER_GLASS,
        border_width,
        radius,
        pad_x,
        pad_y,
    );
    let active = glass_box(
        GLASS_SURFACE_FOCUS,
        BORDER_FOCUS,
        border_width,
        radius,
        pad_x,
        pad_y,
    );
    let pressed = glass_box(
        GLASS_SURFACE_DEEP,
        TEXT_CYAN,
        border_width,
        radius,
        pad_x,
        pad_y,
    );
    let disabled = glass_box(
        GLASS_SURFACE_DISABLED,
        BORDER_SUBTLE,
        border_width,
        radius,
        pad_x,
        pad_y,
    );

    button.add_theme_stylebox_override("normal", &normal);
    button.add_theme_stylebox_override("hover", &active);
    button.add_theme_stylebox_override("focus", &active);
    button.add_theme_stylebox_override("pressed", &pressed);
    button.add_theme_stylebox_override("disabled", &disabled);

    button.add_theme_color_override("font_color", TEXT_WHITE);
    button.add_theme_color_override("font_hover_color", TEXT_GOLD);
    button.add_theme_color_override("font_focus_color", TEXT_GOLD);
    button.add_theme_color_override("font_pressed_color", TEXT_CYAN);
    button.add_theme_color_override("font_disabled_color", TEXT_MUTED);
}

/// Primary glass button at base `1.0` scale (Setup ROM actions).
pub(crate) fn style_primary_button(button: &mut Gd<Button>) {
    style_primary_button_scaled(button, 1.0);
}

/// Primary glass button scaled cleanly for HiDPI viewports.
pub(crate) fn style_primary_button_scaled(button: &mut Gd<Button>, scale: f32) {
    button.set_h_size_flags(SizeFlags::SHRINK_CENTER);
    apply_button_styles(
        button,
        scaled_font(18, scale),
        scaled_border_width(1, scale),
        scaled_radius(8.0, scale),
        24.0 * scale,
        10.0 * scale,
    );
}

/// Compact row button for steppers, bindings, and inline actions, scaled cleanly.
pub(crate) fn style_compact_button(button: &mut Gd<Button>, scale: f32) {
    button.set_h_size_flags(SizeFlags::SHRINK_CENTER);
    apply_button_styles(
        button,
        scaled_font(14, scale),
        scaled_border_width(1, scale),
        scaled_radius(6.0, scale),
        12.0 * scale,
        5.0 * scale,
    );
}

/// Full-width pause/system drawer menu button scaled cleanly with `scale`.
pub(crate) fn style_menu_button(button: &mut Gd<Button>, selected: bool, scale: f32) {
    style_primary_button_scaled(button, scale);
    button.set_h_size_flags(SizeFlags::EXPAND_FILL);
    button.add_theme_font_size_override("font_size", scaled_font(15, scale));
    let bg = if selected {
        GLASS_SURFACE_FOCUS
    } else {
        GLASS_SURFACE
    };
    let border = if selected { BORDER_FOCUS } else { BORDER_GLASS };
    let bw = if selected {
        scaled_border_width(2, scale)
    } else {
        scaled_border_width(1, scale)
    };
    let hover_bw = scaled_border_width(2, scale);
    let radius = scaled_radius(8.0, scale);
    let pad_x = 16.0 * scale;
    let pad_y = 9.0 * scale;
    let normal = glass_box(bg, border, bw, radius, pad_x, pad_y);
    let hover = glass_box(
        GLASS_SURFACE_FOCUS,
        BORDER_FOCUS,
        hover_bw,
        radius,
        pad_x,
        pad_y,
    );
    let pressed = glass_box(GLASS_SURFACE_DEEP, TEXT_CYAN, bw, radius, pad_x, pad_y);
    button.add_theme_stylebox_override("normal", &normal);
    button.add_theme_stylebox_override("hover", &hover);
    button.add_theme_stylebox_override("focus", &hover);
    button.add_theme_stylebox_override("pressed", &pressed);
    button.add_theme_color_override("font_color", if selected { TEXT_GOLD } else { TEXT_WHITE });
    button.add_theme_color_override("font_hover_color", TEXT_GOLD);
    button.add_theme_color_override("font_pressed_color", TEXT_CYAN);
}

/// Tab pill button highlighted with active Slate-Indigo tint and gold outline.
pub(crate) fn style_tab_button(button: &mut Gd<Button>, active: bool, scale: f32) {
    button.set_h_size_flags(SizeFlags::EXPAND_FILL);
    let bg = if active {
        GLASS_SURFACE_FOCUS
    } else {
        GLASS_SURFACE
    };
    let border = if active { BORDER_FOCUS } else { BORDER_GLASS };
    let bw = scaled_border_width(1, scale);
    let radius = scaled_radius(6.0, scale);
    let pad_x = 12.0 * scale;
    let pad_y = 6.0 * scale;
    let normal = glass_box(bg, border, bw, radius, pad_x, pad_y);
    let focus = glass_box(GLASS_SURFACE_FOCUS, BORDER_FOCUS, bw, radius, pad_x, pad_y);
    button.add_theme_font_size_override("font_size", scaled_font(15, scale));
    button.add_theme_stylebox_override("normal", &normal);
    button.add_theme_stylebox_override("hover", &focus);
    button.add_theme_stylebox_override("focus", &focus);
    button.add_theme_stylebox_override("pressed", &focus);
    button.add_theme_color_override("font_color", if active { TEXT_GOLD } else { TEXT_MUTED });
    button.add_theme_color_override("font_hover_color", TEXT_GOLD);
    button.add_theme_color_override("font_focus_color", TEXT_GOLD);
    button.add_theme_color_override("font_pressed_color", TEXT_CYAN);
}

/// Progress bar used during in-process ROM pack builds.
pub(crate) fn progress_bar() -> Gd<ProgressBar> {
    let mut bar = ProgressBar::new_alloc();
    bar.set_min(0.0);
    bar.set_max(100.0);
    bar.set_value(0.0);
    bar.set_show_percentage(false);
    bar.set_custom_minimum_size(Vector2::new(420.0, 12.0));
    bar.set_h_size_flags(SizeFlags::SHRINK_CENTER);
    bar.set_visible(false);

    let bg = glass_box(TRACK_BG, BORDER_SUBTLE, 1, 4, 0.0, 0.0);
    let fill = glass_box(TEXT_CYAN, TEXT_CYAN, 0, 4, 0.0, 0.0);
    bar.add_theme_stylebox_override("background", &bg);
    bar.add_theme_stylebox_override("fill", &fill);
    bar
}

/// Removes and frees all direct children of `node` without leaving orphan objects.
pub(crate) fn clear_children(node: &mut Node) {
    let count = node.get_child_count();
    for idx in (0..count).rev() {
        if let Some(mut child) = node.get_child(idx) {
            node.remove_child(&child);
            child.queue_free();
        }
    }
}
