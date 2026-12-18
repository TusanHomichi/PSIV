//! Non-blocking top-right notification toast `CanvasLayer` (`layer = 115`)
//! backed by [`psiv_shell::toast`].

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, MouseFilter, SizeFlags};
use godot::classes::{CanvasLayer, ICanvasLayer, MarginContainer, PanelContainer, VBoxContainer};
use godot::global::HorizontalAlignment;
use godot::prelude::*;

use super::LAYER_TOAST;
use super::theme::{
    GLASS_PANEL_BG, TEXT_CYAN, TEXT_GOLD, TEXT_GREEN, TEXT_MUTED, clear_children, glass_box,
    scaled_border_width, scaled_font, scaled_radius, styled_label_aligned, ui_scale_factor,
};

pub(crate) use psiv_shell::toast::{ToastQueue, ToastTick, ToastTone};

fn tone_accent(tone: ToastTone) -> Color {
    match tone {
        ToastTone::Info => TEXT_CYAN,
        ToastTone::Success => TEXT_GREEN,
        ToastTone::Warning => TEXT_GOLD,
    }
}

/// Always-mounted overlay layer rendering stacked corner toasts above all shell modals.
#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct ToastLayer {
    base: Base<CanvasLayer>,
    queue: ToastQueue,
    suppressed: bool,
    dirty: bool,
    ui_scale_pct: u8,
    last_viewport_h: f32,
    margin: Option<Gd<MarginContainer>>,
    stack: Option<Gd<VBoxContainer>>,
    cards: Vec<Gd<PanelContainer>>,
}

impl ToastLayer {
    pub(crate) fn create() -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            queue: ToastQueue::default(),
            suppressed: false,
            dirty: false,
            ui_scale_pct: 100,
            last_viewport_h: 800.0,
            margin: None,
            stack: None,
            cards: Vec::new(),
        })
    }

    fn viewport_size(&self) -> Vector2 {
        self.base()
            .get_viewport()
            .map_or(Vector2::new(1280.0, 800.0), |vp| vp.get_visible_rect().size)
    }

    /// Updates the user UI scale preference (`100` / `125` / `150`), rescaling
    /// margins and any currently displayed toast cards on the next frame.
    pub(crate) fn set_ui_scale_pct(&mut self, ui_scale_pct: u8) {
        if self.ui_scale_pct == ui_scale_pct {
            return;
        }
        self.ui_scale_pct = ui_scale_pct;
        let vp = self.viewport_size();
        let scale = ui_scale_factor(vp.y, self.ui_scale_pct);
        self.apply_container_scale(scale);
        if !self.queue.entries().is_empty() {
            self.dirty = true;
        }
    }

    fn apply_container_scale(&mut self, scale: f32) {
        let pad = (16.0 * scale).round().clamp(10.0, 48.0) as i32;
        if let Some(margin) = self.margin.as_mut() {
            for side in ["margin_left", "margin_right", "margin_top", "margin_bottom"] {
                margin.add_theme_constant_override(side, pad);
            }
        }
        if let Some(stack) = self.stack.as_mut() {
            stack.add_theme_constant_override("separation", (8.0 * scale).round().max(4.0) as i32);
        }
    }

    /// Suppresses all toast rendering when `verification_neutral` is true.
    pub(crate) fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
        if suppressed && (!self.queue.entries().is_empty() || !self.cards.is_empty()) {
            self.queue.clear();
            self.dirty = true;
        }
    }

    /// Queues a top-right toast unless suppressed by verification neutrality.
    pub(crate) fn push(&mut self, tone: ToastTone, title: &str, detail: &str) {
        if self.suppressed {
            return;
        }
        self.queue.push(tone, title, detail);
        self.dirty = true;
    }

    fn rebuild(&mut self) {
        self.dirty = false;
        self.cards.clear();
        let vp = self.viewport_size();
        self.last_viewport_h = vp.y;
        let scale = ui_scale_factor(vp.y, self.ui_scale_pct);
        self.apply_container_scale(scale);
        let Some(stack) = self.stack.as_mut() else {
            return;
        };
        clear_children(stack.upcast_mut::<godot::classes::Node>());
        if self.suppressed {
            return;
        }
        let max_card_w = (vp.x - 32.0 * scale).max(200.0);
        let card_w = (280.0 * scale).round().min(max_card_w);
        let radius = scaled_radius(8.0, scale);
        let border_w = scaled_border_width(1, scale);
        let pad_x = 14.0 * scale;
        let pad_y = 9.0 * scale;
        let shadow = (8.0 * scale).round().clamp(4.0, 20.0) as i32;
        let title_font = scaled_font(14, scale);
        let detail_font = scaled_font(12, scale);
        let inner_sep = (2.0 * scale).round().max(1.0) as i32;
        for entry in self.queue.entries() {
            let alpha = entry.alpha();
            let mut card = PanelContainer::new_alloc();
            card.set_mouse_filter(MouseFilter::IGNORE);
            card.set_custom_minimum_size(Vector2::new(card_w, 0.0));
            let border = tone_accent(entry.tone);
            let mut style = glass_box(
                GLASS_PANEL_BG,
                Color::from_rgba(border.r, border.g, border.b, 0.85),
                border_w,
                radius,
                pad_x,
                pad_y,
            );
            style.set_shadow_size(shadow);
            style.set_shadow_color(Color::from_rgba(0.0, 0.01, 0.05, 0.35));
            card.add_theme_stylebox_override("panel", &style);

            let mut col = VBoxContainer::new_alloc();
            col.set_mouse_filter(MouseFilter::IGNORE);
            col.add_theme_constant_override("separation", inner_sep);
            col.add_child(&styled_label_aligned(
                &entry.title,
                title_font,
                border,
                false,
                HorizontalAlignment::LEFT,
            ));
            if !entry.detail.is_empty() {
                col.add_child(&styled_label_aligned(
                    &entry.detail,
                    detail_font,
                    TEXT_MUTED,
                    true,
                    HorizontalAlignment::LEFT,
                ));
            }
            card.add_child(&col);
            card.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, alpha));
            stack.add_child(&card);
            self.cards.push(card);
        }
    }

    fn update_fade_alphas(&mut self) {
        if self.cards.len() != self.queue.entries().len() {
            self.rebuild();
            return;
        }
        for (card, entry) in self.cards.iter_mut().zip(self.queue.entries()) {
            card.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, entry.alpha()));
        }
    }
}

#[godot_api]
impl ICanvasLayer for ToastLayer {
    fn ready(&mut self) {
        self.base_mut().set_layer(LAYER_TOAST);

        let mut margin = MarginContainer::new_alloc();
        margin.set_anchors_preset(LayoutPreset::FULL_RECT);
        margin.set_mouse_filter(MouseFilter::IGNORE);
        for (side, px) in [
            ("margin_left", 16),
            ("margin_right", 16),
            ("margin_top", 16),
            ("margin_bottom", 16),
        ] {
            margin.add_theme_constant_override(side, px);
        }

        let mut col = VBoxContainer::new_alloc();
        col.set_alignment(AlignmentMode::BEGIN);
        col.set_h_size_flags(SizeFlags::SHRINK_END);
        col.set_v_size_flags(SizeFlags::SHRINK_BEGIN);
        col.set_mouse_filter(MouseFilter::IGNORE);
        col.add_theme_constant_override("separation", 8);

        margin.add_child(&col);
        self.base_mut().add_child(&margin);
        self.margin = Some(margin);
        self.stack = Some(col);
        self.rebuild();
    }

    fn process(&mut self, delta: f64) {
        let tick = self.queue.tick_detailed(delta as f32);
        if !self.queue.entries().is_empty()
            && (self.viewport_size().y - self.last_viewport_h).abs() > 0.5
        {
            self.dirty = true;
        }
        if self.dirty || tick == ToastTick::MembershipChanged {
            self.rebuild();
        } else if tick == ToastTick::FadeOnly {
            self.update_fade_alphas();
        }
    }
}
