//! Non-blocking top-right notification toast queue and `CanvasLayer` (`layer = 115`).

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

const MAX_STACKED_TOASTS: usize = 3;
const HOLD_SECS: f32 = 2.6;
const FADE_SECS: f32 = 0.25;

/// Visual accent severity for a shell toast notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastTone {
    Info,
    Success,
    Warning,
}

impl ToastTone {
    fn accent(self) -> Color {
        match self {
            Self::Info => TEXT_CYAN,
            Self::Success => TEXT_GREEN,
            Self::Warning => TEXT_GOLD,
        }
    }
}

/// Pure notification model entry rendered by [`ToastLayer`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToastEntry {
    pub(crate) tone: ToastTone,
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) remaining_secs: f32,
}

impl ToastEntry {
    /// Returns opacity in `0.0..=1.0`, fading cleanly during the final `FADE_SECS`.
    pub(crate) fn alpha(&self) -> f32 {
        (self.remaining_secs / FADE_SECS).clamp(0.0, 1.0)
    }
}

/// Outcome of advancing [`ToastQueue`] by one frame, distinguishing in-place
/// fade-out updates from structural membership changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastTick {
    Idle,
    FadeOnly,
    MembershipChanged,
}

/// Pure timed FIFO notification stack bounded to [`MAX_STACKED_TOASTS`].
#[derive(Clone, Debug, Default)]
pub(crate) struct ToastQueue {
    entries: Vec<ToastEntry>,
}

impl ToastQueue {
    /// Appends a notification, evicting the oldest entry if the stack exceeds 3 items.
    pub(crate) fn push(&mut self, tone: ToastTone, title: &str, detail: &str) {
        if self.entries.len() >= MAX_STACKED_TOASTS {
            self.entries.remove(0);
        }
        self.entries.push(ToastEntry {
            tone,
            title: title.to_owned(),
            detail: detail.to_owned(),
            remaining_secs: HOLD_SECS + FADE_SECS,
        });
    }

    /// Advances active toast timers by `delta_secs` and classifies whether
    /// membership changed (requiring child rebuild) or only fade alpha changed.
    pub(crate) fn tick_detailed(&mut self, delta_secs: f32) -> ToastTick {
        if self.entries.is_empty() {
            return ToastTick::Idle;
        }
        let dt = delta_secs.max(0.0);
        let mut fading = false;
        for entry in &mut self.entries {
            entry.remaining_secs -= dt;
            if entry.remaining_secs <= FADE_SECS {
                fading = true;
            }
        }
        let before = self.entries.len();
        self.entries.retain(|entry| entry.remaining_secs > 0.0);
        if self.entries.len() != before {
            ToastTick::MembershipChanged
        } else if fading {
            ToastTick::FadeOnly
        } else {
            ToastTick::Idle
        }
    }

    /// Advances active toast timers by `delta_secs` and returns true when redraw is needed.
    #[cfg(test)]
    pub(crate) fn tick(&mut self, delta_secs: f32) -> bool {
        self.tick_detailed(delta_secs) != ToastTick::Idle
    }

    /// Clears all queued toasts (used when verification neutrality is enabled).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Read-only view of currently active toasts (oldest first).
    pub(crate) fn entries(&self) -> &[ToastEntry] {
        &self.entries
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
            let border = entry.tone.accent();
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
            let title_col = entry.tone.accent();
            col.add_child(&styled_label_aligned(
                &entry.title,
                title_font,
                title_col,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_tick_separates_hold_fade_in_place_and_expiry_membership_changes() {
        let mut q = ToastQueue::default();
        assert_eq!(q.tick_detailed(0.1), ToastTick::Idle);

        q.push(ToastTone::Success, "Saved", "Slot 1");
        // Still well inside the hold window: no visual change.
        assert_eq!(q.tick_detailed(2.0), ToastTick::Idle);
        assert_eq!(q.entries()[0].alpha(), 1.0);

        // Enter fade window without expiring: in-place modulate update only.
        assert_eq!(q.tick_detailed(0.65), ToastTick::FadeOnly);
        assert_eq!(q.entries().len(), 1);
        assert!(q.entries()[0].alpha() > 0.0 && q.entries()[0].alpha() < 1.0);

        // Subsequent fade frames keep returning FadeOnly (never rebuilding nodes).
        let prev_alpha = q.entries()[0].alpha();
        assert_eq!(q.tick_detailed(0.05), ToastTick::FadeOnly);
        assert!(q.entries()[0].alpha() < prev_alpha);

        // Final step expires the toast -> membership change triggers rebuild.
        assert_eq!(q.tick_detailed(0.3), ToastTick::MembershipChanged);
        assert!(q.entries().is_empty());
        assert_eq!(q.tick_detailed(0.1), ToastTick::Idle);
    }
}
