//! Non-blocking top-right notification toast queue and `CanvasLayer` (`layer = 115`).

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, MouseFilter, SizeFlags};
use godot::classes::{CanvasLayer, ICanvasLayer, MarginContainer, VBoxContainer};
use godot::global::HorizontalAlignment;
use godot::prelude::*;

use super::LAYER_TOAST;
use super::theme::{
    GLASS_PANEL_BG, TEXT_CYAN, TEXT_GOLD, TEXT_GREEN, TEXT_MUTED, TEXT_WHITE, clear_children,
    glass_box, styled_label_aligned,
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

    /// Advances active toast timers by `delta_secs` and returns true when redraw is needed.
    pub(crate) fn tick(&mut self, delta_secs: f32) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let dt = delta_secs.max(0.0);
        let mut fading_or_expired = false;
        for entry in &mut self.entries {
            entry.remaining_secs -= dt;
            if entry.remaining_secs <= FADE_SECS {
                fading_or_expired = true;
            }
        }
        let before = self.entries.len();
        self.entries.retain(|entry| entry.remaining_secs > 0.0);
        fading_or_expired || self.entries.len() != before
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
    stack: Option<Gd<VBoxContainer>>,
}

impl ToastLayer {
    pub(crate) fn create() -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            queue: ToastQueue::default(),
            suppressed: false,
            dirty: false,
            stack: None,
        })
    }

    /// Suppresses all toast rendering when `verification_neutral` is true.
    pub(crate) fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
        if suppressed && !self.queue.entries().is_empty() {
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
        let Some(stack) = self.stack.as_mut() else {
            return;
        };
        clear_children(stack.upcast_mut::<godot::classes::Node>());
        if self.suppressed {
            return;
        }
        for entry in self.queue.entries() {
            let alpha = entry.alpha();
            let mut card = godot::classes::PanelContainer::new_alloc();
            card.set_mouse_filter(MouseFilter::IGNORE);
            card.set_custom_minimum_size(Vector2::new(280.0, 0.0));
            let border = entry.tone.accent();
            let mut style = glass_box(
                Color::from_rgba(
                    GLASS_PANEL_BG.r,
                    GLASS_PANEL_BG.g,
                    GLASS_PANEL_BG.b,
                    GLASS_PANEL_BG.a * alpha,
                ),
                Color::from_rgba(border.r, border.g, border.b, 0.85 * alpha),
                1,
                8,
                14.0,
                9.0,
            );
            style.set_shadow_size(8);
            style.set_shadow_color(Color::from_rgba(0.0, 0.01, 0.05, 0.35 * alpha));
            card.add_theme_stylebox_override("panel", &style);

            let mut col = VBoxContainer::new_alloc();
            col.set_mouse_filter(MouseFilter::IGNORE);
            col.add_theme_constant_override("separation", 2);
            let title_col = entry.tone.accent();
            col.add_child(&styled_label_aligned(
                &entry.title,
                14,
                Color::from_rgba(title_col.r, title_col.g, title_col.b, alpha),
                false,
                HorizontalAlignment::LEFT,
            ));
            if !entry.detail.is_empty() {
                col.add_child(&styled_label_aligned(
                    &entry.detail,
                    12,
                    Color::from_rgba(TEXT_MUTED.r, TEXT_MUTED.g, TEXT_MUTED.b, alpha),
                    true,
                    HorizontalAlignment::LEFT,
                ));
            }
            let _ = TEXT_WHITE;
            card.add_child(&col);
            stack.add_child(&card);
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
        self.stack = Some(col);
        self.rebuild();
    }

    fn process(&mut self, delta: f64) {
        if self.queue.tick(delta as f32) || self.dirty {
            self.rebuild();
        }
    }
}
