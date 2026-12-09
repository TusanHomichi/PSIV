//! Responsive layout calculations, scaled chrome styling, and row card builders
//! extracted from [`super::title_overlay`] so both modules stay concise and fit
//! viewports from `640x448` through `3840x2160`.

use std::path::PathBuf;

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::SizeFlags;
use godot::classes::{
    Button, Control, HBoxContainer, Label, MarginContainer, PanelContainer, ScrollContainer,
    VBoxContainer,
};
use godot::global::HorizontalAlignment;
use godot::prelude::*;

use crate::mod_ui::manager_state::format_advisory_badge;
use crate::mod_ui::{ModListRow, ModRowStatus};
use crate::shell_ui::{
    BORDER_FOCUS, BORDER_GLASS, BlurBackdrop, GLASS_SURFACE, OverlayBounds, TEXT_CYAN, TEXT_ERROR,
    TEXT_GOLD, TEXT_GREEN, TEXT_MUTED, TEXT_WHITE, apply_row_card_style, apply_window_style,
    compact_card, glass_box, scaled_border_width, scaled_font, scaled_radius, style_compact_button,
    style_primary_button_scaled, styled_label, styled_label_aligned, ui_scale_factor,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RowFocusKind {
    #[default]
    Toggle,
    MoveUp,
    MoveDown,
}

/// Resolved responsive geometry for `TitleModsOverlay` across `640x448`..=`3840x2160`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ModModalLayout {
    pub(crate) bounds: OverlayBounds,
    pub(crate) scale: f32,
    pub(crate) pad_x: f32,
    pub(crate) pad_y: f32,
    pub(crate) col_width: f32,
    pub(crate) scroll_width: f32,
    pub(crate) scroll_height: f32,
    pub(crate) hud_margin: i32,
    pub(crate) notice_text_width: f32,
}

impl ModModalLayout {
    pub(crate) fn for_viewport(viewport: Vector2, ui_scale_pct: u8) -> Self {
        let vw = viewport.x.max(320.0);
        let vh = viewport.y.max(240.0);
        let bounds = OverlayBounds::for_viewport(Vector2::new(vw, vh), false);
        let raw_scale = ui_scale_factor(vh, ui_scale_pct);
        let scale = raw_scale.min((bounds.panel_rect.size.x / 560.0).max(0.80));
        let pad_x = (24.0 * scale).round().clamp(12.0, 56.0);
        let pad_y = (18.0 * scale).round().clamp(10.0, 42.0);
        let col_width = (bounds.panel_rect.size.x - pad_x * 2.0).max(240.0);
        let scroll_width = (col_width - 8.0 * scale).max(220.0);
        let chrome_h = (170.0 * scale).min(bounds.panel_rect.size.y * 0.52);
        let scroll_height = (bounds.panel_rect.size.y - pad_y * 2.0 - chrome_h).max(110.0);
        let hud_margin = (12.0 * scale).round().clamp(8.0, 32.0) as i32;
        let max_notice_w = (vw - 140.0 * scale).max(240.0);
        let notice_text_width = (vw * 0.62).round().clamp(240.0, max_notice_w).min(1280.0);
        Self {
            bounds,
            scale,
            pad_x,
            pad_y,
            col_width,
            scroll_width,
            scroll_height,
            hud_margin,
            notice_text_width,
        }
    }
}

pub(super) struct ModRowEntry {
    pub(super) id: String,
    pub(super) panel: Gd<PanelContainer>,
    pub(super) up_btn: Option<Gd<Button>>,
    pub(super) dn_btn: Option<Gd<Button>>,
    pub(super) toggle_btn: Option<Gd<Button>>,
    pub(super) toggle_target: Option<(PathBuf, bool)>,
}

impl ModRowEntry {
    pub(super) fn focus_button(&mut self, kind: RowFocusKind) -> Option<&mut Gd<Button>> {
        let (first, second, third) = match kind {
            RowFocusKind::MoveUp => (&mut self.up_btn, &mut self.dn_btn, &mut self.toggle_btn),
            RowFocusKind::MoveDown => (&mut self.dn_btn, &mut self.up_btn, &mut self.toggle_btn),
            RowFocusKind::Toggle => (&mut self.toggle_btn, &mut self.up_btn, &mut self.dn_btn),
        };
        first.as_mut().or(second.as_mut()).or(third.as_mut())
    }
}

#[derive(Default)]
pub(super) struct OverlayNodes {
    pub(super) hud_bar: Option<Gd<MarginContainer>>,
    pub(super) hud_row: Option<Gd<HBoxContainer>>,
    pub(super) active_banner: Option<Gd<PanelContainer>>,
    pub(super) active_banner_label: Option<Gd<Label>>,
    pub(super) mods_button: Option<Gd<Button>>,
    pub(super) notice_container: Option<Gd<MarginContainer>>,
    pub(super) notice_card: Option<Gd<PanelContainer>>,
    pub(super) notice_hbox: Option<Gd<HBoxContainer>>,
    pub(super) notice_text_col: Option<Gd<VBoxContainer>>,
    pub(super) notice_title: Option<Gd<Label>>,
    pub(super) notice_detail: Option<Gd<Label>>,
    pub(super) notice_ok_btn: Option<Gd<Button>>,
    pub(super) modal_blur: Option<BlurBackdrop>,
    pub(super) modal_host: Option<Gd<Control>>,
    pub(super) modal_panel: Option<Gd<PanelContainer>>,
    pub(super) modal_col: Option<Gd<VBoxContainer>>,
    pub(super) modal_title: Option<Gd<Label>>,
    pub(super) modal_scroll: Option<Gd<ScrollContainer>>,
    pub(super) modal_rows: Option<Gd<VBoxContainer>>,
    pub(super) modal_status: Option<Gd<Label>>,
    pub(super) modal_footer: Option<Gd<HBoxContainer>>,
    pub(super) rescan_button: Option<Gd<Button>>,
    pub(super) auto_sort_button: Option<Gd<Button>>,
    pub(super) reload_button: Option<Gd<Button>>,
    pub(super) close_button: Option<Gd<Button>>,
    pub(super) footer_prompts: Option<Gd<HBoxContainer>>,
}

impl OverlayNodes {
    /// Applies scaled margins, fonts, card paddings, and modal dimensions across
    /// all persistent HUD, save-notice, and Installed Mods modal chrome nodes.
    pub(super) fn apply_layout(&mut self, layout: ModModalLayout, viewport_x: f32) {
        let s = layout.scale;
        let bw = scaled_border_width(1, s);
        let r6 = scaled_radius(6.0, s);

        if let Some(bar) = self.hud_bar.as_mut() {
            let m = layout.hud_margin;
            set_margins(bar, [m, m, m, 0]);
        }
        if let Some(row) = self.hud_row.as_mut() {
            row.add_theme_constant_override("separation", (10.0 * s).round() as i32);
        }
        if let Some(btn) = self.mods_button.as_mut() {
            style_compact_button(btn, s);
        }
        if let Some(banner) = self.active_banner.as_mut() {
            banner.add_theme_stylebox_override(
                "panel",
                &glass_box(GLASS_SURFACE, BORDER_GLASS, bw, r6, 12.0 * s, 6.0 * s),
            );
        }
        if let Some(lbl) = self.active_banner_label.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(14, s));
        }

        if let Some(nc) = self.notice_container.as_mut() {
            let mx = (24.0 * s).round().clamp(12.0, 48.0) as i32;
            let my = (12.0 * s).round().clamp(8.0, 28.0) as i32;
            set_margins(nc, [mx, mx, my, my]);
        }
        if let Some(card) = self.notice_card.as_mut() {
            card.add_theme_stylebox_override(
                "panel",
                &glass_box(GLASS_SURFACE, BORDER_FOCUS, bw, r6, 16.0 * s, 8.0 * s),
            );
        }
        if let Some(hbox) = self.notice_hbox.as_mut() {
            hbox.add_theme_constant_override("separation", (14.0 * s).round() as i32);
        }
        if let Some(tcol) = self.notice_text_col.as_mut() {
            tcol.set_custom_minimum_size(Vector2::new(layout.notice_text_width, 0.0));
            tcol.add_theme_constant_override("separation", (3.0 * s).round().max(1.0) as i32);
        }
        if let Some(lbl) = self.notice_title.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(15, s));
        }
        if let Some(lbl) = self.notice_detail.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(13, s));
        }
        if let Some(btn) = self.notice_ok_btn.as_mut() {
            style_compact_button(btn, s);
        }

        if let Some(panel) = self.modal_panel.as_mut() {
            apply_window_style(panel, false, layout.pad_x, layout.pad_y, s);
        }
        if let Some(col) = self.modal_col.as_mut() {
            col.set_custom_minimum_size(Vector2::new(layout.col_width, 0.0));
            col.add_theme_constant_override("separation", (12.0 * s).round() as i32);
        }
        if let Some(title) = self.modal_title.as_mut() {
            title.add_theme_font_size_override("font_size", scaled_font(21, s));
        }
        if let Some(scroll) = self.modal_scroll.as_mut() {
            scroll.set_custom_minimum_size(Vector2::new(layout.scroll_width, layout.scroll_height));
        }
        if let Some(rows) = self.modal_rows.as_mut() {
            rows.add_theme_constant_override("separation", (8.0 * s).round() as i32);
        }
        if let Some(status) = self.modal_status.as_mut() {
            status.add_theme_font_size_override("font_size", scaled_font(14, s));
        }
        if let Some(footer) = self.modal_footer.as_mut() {
            footer.add_theme_constant_override("separation", (12.0 * s).round() as i32);
        }
        if let Some(rescan) = self.rescan_button.as_mut() {
            style_compact_button(rescan, s);
        }
        if let Some(auto_sort) = self.auto_sort_button.as_mut() {
            style_compact_button(auto_sort, s);
        }
        if let Some(reload) = self.reload_button.as_mut() {
            style_primary_button_scaled(reload, s);
        }
        if let Some(close) = self.close_button.as_mut() {
            style_primary_button_scaled(close, s);
        }
        if let Some(blur) = self.modal_blur.as_mut() {
            blur.set_region(
                layout.bounds.blur_rect,
                viewport_x,
                layout.bounds.scrim_tint,
            );
        }
    }
}

pub(super) fn make_vbox(sep: i32, expand: bool) -> Gd<VBoxContainer> {
    let mut b = VBoxContainer::new_alloc();
    b.add_theme_constant_override("separation", sep);
    if expand {
        b.set_h_size_flags(SizeFlags::EXPAND_FILL);
    }
    b
}

pub(super) fn make_hbox(sep: i32, center: bool) -> Gd<HBoxContainer> {
    let mut b = HBoxContainer::new_alloc();
    b.add_theme_constant_override("separation", sep);
    if center {
        b.set_alignment(AlignmentMode::CENTER);
    }
    b
}

pub(super) fn left_label(text: &str, size: i32, color: Color) -> Gd<Label> {
    styled_label_aligned(text, size, color, true, HorizontalAlignment::LEFT)
}

pub(super) fn set_margins(margin: &mut Gd<MarginContainer>, margins: [i32; 4]) {
    let sides = ["margin_left", "margin_right", "margin_top", "margin_bottom"];
    for (side, px) in sides.into_iter().zip(margins) {
        margin.add_theme_constant_override(side, px);
    }
}

pub(super) fn set_vis<T: Inherits<godot::classes::CanvasItem>>(
    node: &mut Option<Gd<T>>,
    vis: bool,
) {
    if let Some(n) = node.as_mut() {
        n.upcast_mut::<godot::classes::CanvasItem>()
            .set_visible(vis);
    }
}

pub(super) fn make_row_btn(
    label: &str,
    scale: f32,
    on_press: impl FnMut() + 'static,
) -> Gd<Button> {
    let mut btn = Button::new_alloc();
    btn.set_text(label);
    style_compact_button(&mut btn, scale);
    btn.signals().pressed().connect(on_press);
    btn
}

pub(super) fn format_row_title(row: &ModListRow) -> String {
    let prefix = row.load_slot.map_or("--".to_owned(), |s| format!("#{s}"));
    let ver = if row.version.is_empty() {
        String::new()
    } else {
        format!(" v{}", row.version)
    };
    let ord = row
        .order
        .map_or(String::new(), |o| format!("  (order {o})"));
    let tc = if row.replaces_base {
        "  [TOTAL CONVERSION]"
    } else {
        ""
    };
    format!("{prefix}  {}{ver}  [{}]{ord}{tc}", row.name, row.id)
}

/// Builds one scaled mod row card inside the Installed Mods modal list.
pub(super) fn build_mod_row_card(
    row: ModListRow,
    selected: bool,
    scale: f32,
    mut make_move: impl FnMut(bool, &str, &str, isize) -> Option<Gd<Button>>,
    mut make_toggle: impl FnMut(PathBuf, String, bool) -> Gd<Button>,
) -> ModRowEntry {
    let mut hbox = make_hbox((10.0 * scale).round() as i32, false);
    hbox.set_h_size_flags(SizeFlags::EXPAND_FILL);
    let mut info = make_vbox((2.0 * scale).round().max(1.0) as i32, true);

    let title = format_row_title(&row);
    let title_col = if row.replaces_base {
        TEXT_GOLD
    } else {
        TEXT_WHITE
    };
    info.add_child(&left_label(&title, scaled_font(15, scale), title_col));
    if !row.dependencies.is_empty() {
        let req = format!("Requires: {}", row.dependencies.join(", "));
        info.add_child(&left_label(&req, scaled_font(12, scale), TEXT_CYAN));
    }
    if let Some(desc) = &row.description {
        let c = if row.status == ModRowStatus::Invalid {
            TEXT_ERROR
        } else {
            TEXT_MUTED
        };
        info.add_child(&left_label(desc, scaled_font(13, scale), c));
    }
    const MAX_ROW_ADVISORIES: usize = 3;
    for advisory in row.advisories.iter().take(MAX_ROW_ADVISORIES) {
        let badge = format_advisory_badge(advisory.kind);
        let color = if advisory.kind.is_blocking() {
            TEXT_ERROR
        } else {
            TEXT_GOLD
        };
        let text = format!("{badge} {}", advisory.detail);
        info.add_child(&left_label(&text, scaled_font(12, scale), color));
    }
    if row.advisories.len() > MAX_ROW_ADVISORIES {
        let extra = row.advisories.len() - MAX_ROW_ADVISORIES;
        info.add_child(&left_label(
            &format!("(+{extra} more advisory note(s))"),
            scaled_font(12, scale),
            TEXT_GOLD,
        ));
    }
    hbox.add_child(&info);

    let status_col = match row.status {
        ModRowStatus::Active => TEXT_GREEN,
        ModRowStatus::EnabledPendingReload => TEXT_CYAN,
        ModRowStatus::ReorderedPendingReload => TEXT_GOLD,
        ModRowStatus::Disabled | ModRowStatus::DisabledPendingReload => TEXT_MUTED,
        ModRowStatus::Bypassed => TEXT_GOLD,
        ModRowStatus::Invalid => TEXT_ERROR,
    };
    hbox.add_child(&styled_label(
        row.status.badge_text(),
        scaled_font(13, scale),
        status_col,
        false,
    ));

    let up_btn = make_move(row.can_move_up, "Up", &row.id, -1);
    if let Some(btn) = up_btn.as_ref() {
        hbox.add_child(btn);
    }
    let dn_btn = make_move(row.can_move_down, "Dn", &row.id, 1);
    if let Some(btn) = dn_btn.as_ref() {
        hbox.add_child(btn);
    }
    let toggle_target = row.toggle_dir.zip(row.next_enabled);
    let toggle_btn = toggle_target.clone().map(|(dir, next)| {
        let btn = make_toggle(dir, row.id.clone(), next);
        hbox.add_child(&btn);
        btn
    });

    let pad_x = 12.0 * scale;
    let pad_y = 8.0 * scale;
    let mut row_panel = compact_card(&hbox, pad_x, pad_y, BORDER_GLASS);
    apply_row_card_style(&mut row_panel, selected, pad_x, pad_y, scale);

    ModRowEntry {
        id: row.id,
        panel: row_panel,
        up_btn,
        dn_btn,
        toggle_btn,
        toggle_target,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_modal_layout_fits_640x448_through_4k_without_overflow() {
        for (vw, vh) in [
            (640.0, 448.0),
            (1280.0, 800.0),
            (1920.0, 1080.0),
            (3840.0, 2160.0),
        ] {
            for pct in [100u8, 125, 150] {
                let layout = ModModalLayout::for_viewport(Vector2::new(vw, vh), pct);
                let total_w = layout.col_width + layout.pad_x * 2.0;
                assert!(
                    total_w <= vw,
                    "modal width {total_w} overflows {vw}x{vh} at {pct}%"
                );
                assert!(
                    layout.scroll_height < vh && layout.scroll_height >= 110.0,
                    "scroll height {} invalid for {vw}x{vh} at {pct}%",
                    layout.scroll_height
                );
                assert!(
                    layout.notice_text_width < vw,
                    "notice width {} overflows {vw}x{vh} at {pct}%",
                    layout.notice_text_width
                );
            }
        }

        let deck = ModModalLayout::for_viewport(Vector2::new(1280.0, 800.0), 100);
        let uhd = ModModalLayout::for_viewport(Vector2::new(3840.0, 2160.0), 100);
        assert!(uhd.scale > deck.scale * 1.5);
        assert!(uhd.col_width > deck.col_width * 2.0);
        assert!(uhd.scroll_height > deck.scroll_height * 2.0);
    }
}
