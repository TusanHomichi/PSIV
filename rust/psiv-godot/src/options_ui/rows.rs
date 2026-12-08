//! Focus-safe in-place row widgets, section builders, and the live analog
//! deadzone meter for `OptionsOverlay`.

use godot::classes::control::{FocusMode, MouseFilter, SizeFlags};
use godot::classes::{
    Button, ColorRect, Control, HBoxContainer, Label, PanelContainer, StyleBoxFlat, VBoxContainer,
};
use godot::global::HorizontalAlignment;
use godot::prelude::*;
use psiv_data::settings::{BindingSlot, PlayerSettings};

use crate::options_model::{
    OptionRow, OptionsTab, RowControl, format_binding_slot, sections_for_tab,
};
use crate::options_ui::rebind::{RebindListenState, deadzone_threshold, stick_exceeds_deadzone};
use crate::shell_ui::theme::{
    BORDER_SUBTLE, GLASS_SURFACE, GLASS_SURFACE_DEEP, GLASS_SURFACE_DISABLED, GLASS_SURFACE_FOCUS,
    glass_box,
};
use crate::shell_ui::{
    BORDER_FOCUS, BORDER_GLASS, ChoicePill, PILL_OFF_BG, SliderWidget, TEXT_CYAN, TEXT_GOLD,
    TEXT_MUTED, TEXT_WHITE, TRACK_BG, TogglePill, clear_children, compact_card, scaled_font,
    section_header, styled_label_aligned,
};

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
        self.boxes = Some(CachedStyleBoxes {
            row_normal: glass_box(GLASS_SURFACE, BORDER_GLASS, 1, 6, pad_x, pad_y),
            row_focused: glass_box(GLASS_SURFACE_FOCUS, BORDER_FOCUS, 2, 6, pad_x, pad_y),
            tab_active: glass_box(GLASS_SURFACE_FOCUS, BORDER_FOCUS, 1, 6, 12.0, 6.0),
            tab_inactive: glass_box(GLASS_SURFACE, BORDER_GLASS, 1, 6, 12.0, 6.0),
            btn_normal: glass_box(GLASS_SURFACE_DEEP, BORDER_GLASS, 1, 6, 12.0, 5.0),
            btn_focused: glass_box(GLASS_SURFACE_FOCUS, BORDER_FOCUS, 1, 6, 12.0, 5.0),
            btn_listening: glass_box(GLASS_SURFACE_FOCUS, BORDER_FOCUS, 2, 6, 12.0, 5.0),
            btn_modified: glass_box(GLASS_SURFACE_DEEP, TEXT_GOLD, 1, 6, 12.0, 5.0),
            btn_pressed: glass_box(GLASS_SURFACE_DEEP, TEXT_CYAN, 1, 6, 12.0, 5.0),
            btn_disabled: glass_box(GLASS_SURFACE_DISABLED, BORDER_SUBTLE, 1, 6, 12.0, 5.0),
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
            crate::shell_ui::style_tab_button(button, active);
            return;
        };
        button.set_h_size_flags(SizeFlags::EXPAND_FILL);
        button.add_theme_font_size_override("font_size", 15);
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

#[derive(Clone, Copy, Debug)]
pub(crate) enum RowUiAction {
    FocusDescription(&'static str),
    StepRow { row: usize, delta: i32 },
    StartRebind { row: usize, slot: BindingSlot },
    ResetRow(usize),
}

pub(crate) trait ActionSink: GodotClass + 'static {
    fn dispatch_row_action(owner: &mut Gd<Self>, action: RowUiAction);
}

enum RowControlVisual {
    Slider {
        widget: SliderWidget,
        minus: Gd<Button>,
        plus: Gd<Button>,
        min: u8,
        max: u8,
    },
    Cycle {
        pill: ChoicePill,
        minus: Gd<Button>,
        plus: Gd<Button>,
    },
    Step {
        pill: ChoicePill,
    },
    Toggle {
        pill: TogglePill,
        last_enabled: Option<bool>,
    },
    Binding {
        action: &'static str,
        primary: Gd<Button>,
        secondary: Gd<Button>,
        primary_state: Option<BindingButtonState>,
        secondary_state: Option<BindingButtonState>,
        style_gen: u64,
    },
    ActionTrigger {
        pill: ChoicePill,
        button: Gd<Button>,
        last_accent: Option<bool>,
    },
}

/// Persistent widget handles for a single Options row, updated in place so
/// navigation focus and scroll offsets are never dropped while editing.
pub(crate) struct RowVisual {
    pub(crate) panel: Gd<PanelContainer>,
    label: Gd<Label>,
    control: RowControlVisual,
    reset_btn: Option<Gd<Button>>,
    last_focused: Option<bool>,
    last_is_default: Option<bool>,
    style_gen: u64,
}

/// Live horizontal analog stick magnitude bar paired with a gold deadzone line.
pub(crate) struct DeadzoneMeter {
    root: Gd<PanelContainer>,
    fill: Gd<ColorRect>,
    threshold_line: Gd<ColorRect>,
    readout: Gd<Label>,
    track_w: f32,
}

impl DeadzoneMeter {
    pub(crate) fn create(deadzone_pct: u8, scale: f32) -> Self {
        let pad_x = 12.0 * scale;
        let pad_y = 6.0 * scale;
        let mut hbox = HBoxContainer::new_alloc();
        hbox.set_h_size_flags(SizeFlags::EXPAND_FILL);
        hbox.add_theme_constant_override("separation", (10.0 * scale).round() as i32);

        let mut title = styled_label_aligned(
            "Live Left-Stick Meter",
            scaled_font(12, scale),
            TEXT_MUTED,
            false,
            HorizontalAlignment::LEFT,
        );
        title.set_h_size_flags(SizeFlags::EXPAND_FILL);
        hbox.add_child(&title);

        let track_w = (180.0 * scale).round();
        let track_h = (10.0 * scale).round();
        let mut track = Control::new_alloc();
        track.set_custom_minimum_size(Vector2::new(track_w, track_h + 6.0 * scale));
        track.set_v_size_flags(SizeFlags::SHRINK_CENTER);
        track.set_mouse_filter(MouseFilter::IGNORE);

        let mut bg = ColorRect::new_alloc();
        bg.set_position(Vector2::new(0.0, 3.0 * scale));
        bg.set_size(Vector2::new(track_w, track_h));
        bg.set_color(TRACK_BG);
        bg.set_mouse_filter(MouseFilter::IGNORE);
        track.add_child(&bg);

        let mut fill = ColorRect::new_alloc();
        fill.set_position(Vector2::new(0.0, 3.0 * scale));
        fill.set_size(Vector2::new(0.0, track_h));
        fill.set_color(PILL_OFF_BG);
        fill.set_mouse_filter(MouseFilter::IGNORE);
        track.add_child(&fill);

        let mut threshold_line = ColorRect::new_alloc();
        threshold_line.set_size(Vector2::new((2.0 * scale).max(2.0), track_h + 6.0 * scale));
        threshold_line.set_position(Vector2::ZERO);
        threshold_line.set_color(BORDER_FOCUS);
        threshold_line.set_mouse_filter(MouseFilter::IGNORE);
        track.add_child(&threshold_line);
        hbox.add_child(&track);

        let mut readout = styled_label_aligned(
            "No Pad",
            scaled_font(12, scale),
            TEXT_MUTED,
            false,
            HorizontalAlignment::RIGHT,
        );
        readout.set_custom_minimum_size(Vector2::new(92.0 * scale, 0.0));
        hbox.add_child(&readout);

        let mut root = compact_card(&hbox, pad_x, pad_y, BORDER_GLASS);
        root.set_tooltip_text("Live left analog stick deflection relative to deadzone threshold.");

        let mut meter = Self {
            root,
            fill,
            threshold_line,
            readout,
            track_w,
        };
        meter.update(0.0, deadzone_pct, false);
        meter
    }

    pub(crate) fn root(&self) -> &Gd<PanelContainer> {
        &self.root
    }

    pub(crate) fn update(&mut self, magnitude: f32, deadzone_pct: u8, connected: bool) {
        let clamped_mag = magnitude.clamp(0.0, 1.0);
        let threshold = deadzone_threshold(deadzone_pct);
        let active = connected && stick_exceeds_deadzone(clamped_mag, 0.0, deadzone_pct);

        let fill_w = (self.track_w * clamped_mag).round();
        let fill_h = self.fill.get_size().y;
        self.fill.set_size(Vector2::new(fill_w, fill_h));
        self.fill
            .set_color(if active { TEXT_CYAN } else { PILL_OFF_BG });

        let line_w = self.threshold_line.get_size().x;
        let line_x =
            (self.track_w * threshold - line_w * 0.5).clamp(0.0, (self.track_w - line_w).max(0.0));
        self.threshold_line.set_position(Vector2::new(line_x, 0.0));

        let pct = (clamped_mag * 100.0).round() as u8;
        if !connected {
            self.readout.set_text("No Pad");
            self.readout
                .add_theme_color_override("font_color", TEXT_MUTED);
        } else if active {
            self.readout.set_text(&format!("{pct}% Active"));
            self.readout
                .add_theme_color_override("font_color", TEXT_CYAN);
        } else {
            self.readout.set_text(&format!("{pct}% Idle"));
            self.readout
                .add_theme_color_override("font_color", TEXT_MUTED);
        }
    }
}

fn wire_hover_desc<T: ActionSink + GodotClass>(
    ctrl: &mut Gd<Button>,
    owner: &Gd<T>,
    desc: &'static str,
) {
    let mut owner_h = owner.clone();
    ctrl.signals().mouse_entered().connect(move || {
        T::dispatch_row_action(&mut owner_h, RowUiAction::FocusDescription(desc));
    });
}

fn make_action_button<T: ActionSink + GodotClass>(
    text: &str,
    font_px: i32,
    tooltip: &str,
    owner: &Gd<T>,
    desc: &'static str,
    action: RowUiAction,
    cache: &OptionsStyleCache,
) -> Gd<Button> {
    let mut btn = Button::new_alloc();
    btn.set_text(text);
    btn.set_focus_mode(FocusMode::NONE);
    cache.apply_compact_button(&mut btn, BindingButtonState::Normal, Some(font_px));
    if !tooltip.is_empty() {
        btn.set_tooltip_text(tooltip);
    }
    wire_hover_desc(&mut btn, owner, desc);
    let mut owner_c = owner.clone();
    btn.signals().pressed().connect(move || {
        T::dispatch_row_action(&mut owner_c, action);
    });
    btn
}

fn make_stepper_pair<T: ActionSink + GodotClass>(
    idx: usize,
    tip: &str,
    font_px: i32,
    owner: &Gd<T>,
    desc: &'static str,
    cache: &OptionsStyleCache,
) -> (Gd<Button>, Gd<Button>) {
    let minus = make_action_button(
        "<",
        font_px,
        tip,
        owner,
        desc,
        RowUiAction::StepRow {
            row: idx,
            delta: -1,
        },
        cache,
    );
    let plus = make_action_button(
        ">",
        font_px,
        tip,
        owner,
        desc,
        RowUiAction::StepRow { row: idx, delta: 1 },
        cache,
    );
    (minus, plus)
}

fn format_binding_text(
    settings: &PlayerSettings,
    action: &str,
    slot: BindingSlot,
    listening: Option<&RebindListenState>,
) -> String {
    let tag = if slot == BindingSlot::Primary {
        "1"
    } else {
        "2"
    };
    if let Some(listen) = listening
        && listen.matches(action, slot)
    {
        let secs = listen.remaining_secs_ceil().max(1);
        return format!("{tag}: Press input ({secs}s)...");
    }
    let val = format_binding_slot(settings, action, slot);
    format!("{tag}: {val}")
}

/// Layout parameters shared across all rows built for one Options tab.
pub(crate) struct RowBuildLayout<'a> {
    pub(crate) tab: OptionsTab,
    pub(crate) rows: &'a [OptionRow],
    pub(crate) scale: f32,
    pub(crate) is_drawer: bool,
    pub(crate) panel_w: f32,
}

/// Rebuilds all section headers, option row cards, and the Controls deadzone meter.
pub(crate) fn build_tab_rows<T: ActionSink + GodotClass>(
    rows_box: &mut Gd<VBoxContainer>,
    owner: &Gd<T>,
    settings: &PlayerSettings,
    layout: &RowBuildLayout<'_>,
    cache: &OptionsStyleCache,
) -> (Vec<RowVisual>, Option<DeadzoneMeter>) {
    clear_children(rows_box.upcast_mut::<godot::classes::Node>());
    let RowBuildLayout {
        tab,
        rows,
        scale,
        is_drawer,
        panel_w,
    } = *layout;
    let eff_scale = if is_drawer {
        scale.min((panel_w / 490.0).max(0.85))
    } else {
        scale
    };
    let font_row = scaled_font(if is_drawer { 13 } else { 14 }, eff_scale);
    let font_btn = scaled_font(if is_drawer { 12 } else { 13 }, eff_scale);
    let sep = ((if is_drawer { 5.0 } else { 8.0 }) * eff_scale).round() as i32;

    let mut visuals = Vec::with_capacity(rows.len());
    let mut deadzone_meter = None;

    for section in sections_for_tab(rows) {
        rows_box.add_child(&section_header(section.title, eff_scale));

        for (idx, row) in rows
            .iter()
            .enumerate()
            .skip(section.start_row)
            .take(section.row_count)
        {
            let desc = row.description;
            let mut hbox = HBoxContainer::new_alloc();
            hbox.set_h_size_flags(SizeFlags::EXPAND_FILL);
            hbox.add_theme_constant_override("separation", sep);

            let mut label = styled_label_aligned(
                &row.label,
                font_row,
                TEXT_WHITE,
                false,
                HorizontalAlignment::LEFT,
            );
            label.set_h_size_flags(SizeFlags::EXPAND_FILL);
            hbox.add_child(&label);

            let control = match row.control {
                RowControl::Slider {
                    min,
                    max,
                    step,
                    value,
                } => {
                    let tip = format!("{min}..={max} (step {step})");
                    let (mut minus, mut plus) =
                        make_stepper_pair(idx, &tip, font_btn, owner, desc, cache);
                    minus.set_disabled(value <= min);
                    plus.set_disabled(value >= max);
                    hbox.add_child(&minus);

                    let bar_w = (if is_drawer { 76.0 } else { 136.0 }) * eff_scale;
                    let val_w = (if is_drawer { 46.0 } else { 60.0 }) * eff_scale;
                    let widget =
                        SliderWidget::create(value, min, max, &row.value, bar_w, val_w, eff_scale);
                    hbox.add_child(widget.root());
                    hbox.add_child(&plus);

                    RowControlVisual::Slider {
                        widget,
                        minus,
                        plus,
                        min,
                        max,
                    }
                }
                RowControl::Cycle { index, count } => {
                    let tip = format!("{}/{count}", index + 1);
                    let (mut minus, mut plus) =
                        make_stepper_pair(idx, &tip, font_btn, owner, desc, cache);
                    minus.set_disabled(count <= 1);
                    plus.set_disabled(count <= 1);
                    hbox.add_child(&minus);

                    let pill = ChoicePill::create(&row.value, eff_scale);
                    hbox.add_child(pill.root());
                    hbox.add_child(&plus);

                    RowControlVisual::Cycle { pill, minus, plus }
                }
                RowControl::Step => {
                    let (minus, plus) = make_stepper_pair(idx, "", font_btn, owner, desc, cache);
                    hbox.add_child(&minus);

                    let pill = ChoicePill::create(&row.value, eff_scale);
                    hbox.add_child(pill.root());
                    hbox.add_child(&plus);

                    RowControlVisual::Step { pill }
                }
                RowControl::Toggle(enabled) => {
                    let pill = TogglePill::create(enabled, eff_scale);
                    hbox.add_child(pill.root());

                    let button = make_action_button(
                        if is_drawer { "Flip" } else { "Toggle" },
                        font_btn,
                        "Toggle setting",
                        owner,
                        desc,
                        RowUiAction::StepRow { row: idx, delta: 0 },
                        cache,
                    );
                    hbox.add_child(&button);

                    RowControlVisual::Toggle {
                        pill,
                        last_enabled: Some(enabled),
                    }
                }
                RowControl::Binding { action } => {
                    let primary = make_action_button(
                        &format_binding_text(settings, action, BindingSlot::Primary, None),
                        font_btn,
                        "Rebind Primary key/button",
                        owner,
                        desc,
                        RowUiAction::StartRebind {
                            row: idx,
                            slot: BindingSlot::Primary,
                        },
                        cache,
                    );
                    let secondary = make_action_button(
                        &format_binding_text(settings, action, BindingSlot::Secondary, None),
                        font_btn,
                        "Rebind Secondary key/button (Del/Clear removes)",
                        owner,
                        desc,
                        RowUiAction::StartRebind {
                            row: idx,
                            slot: BindingSlot::Secondary,
                        },
                        cache,
                    );
                    hbox.add_child(&primary);
                    hbox.add_child(&secondary);

                    RowControlVisual::Binding {
                        action,
                        primary,
                        secondary,
                        primary_state: None,
                        secondary_state: None,
                        style_gen: 0,
                    }
                }
                RowControl::ActionTrigger => {
                    let active = row.value == "Active";
                    let mut pill = ChoicePill::create(&row.value, eff_scale);
                    pill.set_visible(active);
                    hbox.add_child(pill.root());

                    let btn_label = if row.label.contains("Reset") {
                        "Reset"
                    } else {
                        "Apply"
                    };
                    let button = make_action_button(
                        btn_label,
                        font_btn,
                        desc,
                        owner,
                        desc,
                        RowUiAction::StepRow { row: idx, delta: 0 },
                        cache,
                    );
                    hbox.add_child(&button);

                    RowControlVisual::ActionTrigger {
                        pill,
                        button,
                        last_accent: None,
                    }
                }
            };

            let reset_btn = if matches!(row.control, RowControl::ActionTrigger) {
                None
            } else {
                let mut btn = make_action_button(
                    "↺",
                    font_btn,
                    "Restore default for this option",
                    owner,
                    desc,
                    RowUiAction::ResetRow(idx),
                    cache,
                );
                btn.set_disabled(row.is_default);
                hbox.add_child(&btn);
                Some(btn)
            };

            let mut panel = PanelContainer::new_alloc();
            cache.apply_row_card(&mut panel, false);
            panel.add_child(&hbox);
            panel.set_tooltip_text(row.description);
            rows_box.add_child(&panel);

            if tab == OptionsTab::Controls && row.label == "Analog Deadzone" {
                let meter = DeadzoneMeter::create(settings.input.deadzone_pct, eff_scale);
                rows_box.add_child(meter.root());
                deadzone_meter = Some(meter);
            }

            visuals.push(RowVisual {
                panel,
                label,
                control,
                reset_btn,
                last_focused: Some(false),
                last_is_default: None,
                style_gen: cache.generation(),
            });
        }
    }

    (visuals, deadzone_meter)
}

/// Parameters passed into [`sync_rows_in_place`] for a single frame update.
pub(crate) struct RowSyncCtx<'a> {
    pub(crate) settings: &'a PlayerSettings,
    pub(crate) focused_row: usize,
    pub(crate) focused_slot: BindingSlot,
    pub(crate) listening: Option<&'a RebindListenState>,
    pub(crate) scale: f32,
    pub(crate) cache: &'a OptionsStyleCache,
}

/// Synchronizes all row controls, default markers, focus highlight, and binding
/// slots completely in place without destroying or recreating child nodes.
pub(crate) fn sync_rows_in_place(
    visuals: &mut [RowVisual],
    rows: &[OptionRow],
    ctx: &RowSyncCtx<'_>,
) {
    let RowSyncCtx {
        settings,
        focused_row,
        focused_slot,
        listening,
        scale,
        cache,
    } = *ctx;
    let cache_gen = cache.generation();
    for (idx, (vis, row)) in visuals.iter_mut().zip(rows.iter()).enumerate() {
        let is_focused = idx == focused_row;
        if vis.last_focused != Some(is_focused) || vis.style_gen != cache_gen {
            cache.apply_row_card(&mut vis.panel, is_focused);
            vis.style_gen = cache_gen;
        }

        if vis.last_focused != Some(is_focused) || vis.last_is_default != Some(row.is_default) {
            let label_text = if row.is_default {
                row.label.clone()
            } else {
                format!("• {}", row.label)
            };
            vis.label.set_text(&label_text);
            vis.label.add_theme_color_override(
                "font_color",
                if !row.is_default {
                    TEXT_GOLD
                } else if is_focused {
                    TEXT_CYAN
                } else {
                    TEXT_WHITE
                },
            );
            vis.last_focused = Some(is_focused);
            vis.last_is_default = Some(row.is_default);
        }

        match (&mut vis.control, row.control) {
            (
                RowControlVisual::Slider {
                    widget,
                    minus,
                    plus,
                    min,
                    max,
                },
                RowControl::Slider { value, .. },
            ) => {
                widget.update(value, *min, *max, &row.value);
                minus.set_disabled(value <= *min);
                plus.set_disabled(value >= *max);
            }
            (RowControlVisual::Cycle { pill, minus, plus }, RowControl::Cycle { count, .. }) => {
                pill.set_text(&row.value);
                minus.set_disabled(count <= 1);
                plus.set_disabled(count <= 1);
            }
            (RowControlVisual::Step { pill }, RowControl::Step) => {
                pill.set_text(&row.value);
            }
            (RowControlVisual::Toggle { pill, last_enabled }, RowControl::Toggle(enabled)) => {
                if *last_enabled != Some(enabled) {
                    pill.set_enabled(enabled);
                    *last_enabled = Some(enabled);
                }
            }
            (
                RowControlVisual::Binding {
                    action,
                    primary,
                    secondary,
                    primary_state,
                    secondary_state,
                    style_gen,
                },
                RowControl::Binding { .. },
            ) => {
                let p_listen = listening.is_some_and(|l| l.matches(action, BindingSlot::Primary));
                let s_listen = listening.is_some_and(|l| l.matches(action, BindingSlot::Secondary));
                primary.set_text(&format_binding_text(
                    settings,
                    action,
                    BindingSlot::Primary,
                    listening,
                ));
                secondary.set_text(&format_binding_text(
                    settings,
                    action,
                    BindingSlot::Secondary,
                    listening,
                ));
                let next_p = BindingButtonState::resolve(
                    p_listen,
                    is_focused && focused_slot == BindingSlot::Primary,
                    !row.is_default,
                );
                let next_s = BindingButtonState::resolve(
                    s_listen,
                    is_focused && focused_slot == BindingSlot::Secondary,
                    !row.is_default,
                );
                let gen_changed = *style_gen != cache_gen;
                if gen_changed || *primary_state != Some(next_p) {
                    cache.apply_compact_button(primary, next_p, None);
                    *primary_state = Some(next_p);
                }
                if gen_changed || *secondary_state != Some(next_s) {
                    cache.apply_compact_button(secondary, next_s, None);
                    *secondary_state = Some(next_s);
                }
                *style_gen = cache_gen;
            }
            (
                RowControlVisual::ActionTrigger {
                    pill,
                    button,
                    last_accent,
                },
                RowControl::ActionTrigger,
            ) => {
                let active = row.value == "Active";
                pill.set_text(&row.value);
                pill.set_visible(active);
                if *last_accent != Some(active) {
                    pill.set_accent(active, scale);
                    *last_accent = Some(active);
                }
                button.set_disabled(active && !row.label.contains("Reset"));
            }
            _ => {}
        }

        if let Some(reset_btn) = vis.reset_btn.as_mut() {
            reset_btn.set_disabled(row.is_default);
        }
    }
}
