//! Focus-safe in-place row widgets, section builders, and the live analog
//! deadzone meter for `OptionsOverlay`.

use godot::classes::control::{FocusMode, MouseFilter, SizeFlags};
use godot::classes::{
    Button, ColorRect, Control, HBoxContainer, Label, PanelContainer, VBoxContainer,
};
use godot::global::HorizontalAlignment;
use godot::prelude::*;
use psiv_data::settings::{BindingSlot, PlayerSettings};

use crate::options_model::{
    OptionRow, OptionsTab, RowControl, format_binding_slot, sections_for_tab,
};
use crate::options_ui::rebind::{deadzone_threshold, stick_exceeds_deadzone};
use crate::shell_ui::{
    BORDER_FOCUS, BORDER_GLASS, ChoicePill, PILL_OFF_BG, SliderWidget, TEXT_CYAN, TEXT_GOLD,
    TEXT_MUTED, TEXT_WHITE, TRACK_BG, TogglePill, apply_row_card_style, clear_children,
    compact_card, scaled_font, section_header, style_compact_button, styled_label_aligned,
};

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
    },
    Binding {
        action: &'static str,
        primary: Gd<Button>,
        secondary: Gd<Button>,
    },
    ActionTrigger {
        pill: ChoicePill,
        button: Gd<Button>,
    },
}

/// Persistent widget handles for a single Options row, updated in place so
/// navigation focus and scroll offsets are never dropped while editing.
pub(crate) struct RowVisual {
    pub(crate) panel: Gd<PanelContainer>,
    label: Gd<Label>,
    control: RowControlVisual,
    reset_btn: Option<Gd<Button>>,
    pad_x: f32,
    pad_y: f32,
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
) -> Gd<Button> {
    let mut btn = Button::new_alloc();
    btn.set_text(text);
    btn.set_focus_mode(FocusMode::NONE);
    style_compact_button(&mut btn);
    btn.add_theme_font_size_override("font_size", font_px);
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
    );
    let plus = make_action_button(
        ">",
        font_px,
        tip,
        owner,
        desc,
        RowUiAction::StepRow { row: idx, delta: 1 },
    );
    (minus, plus)
}

fn format_binding_text(
    settings: &PlayerSettings,
    action: &str,
    slot: BindingSlot,
    listening: Option<&(String, BindingSlot)>,
) -> String {
    let tag = if slot == BindingSlot::Primary {
        "1"
    } else {
        "2"
    };
    if listening.is_some_and(|(a, s)| a == action && *s == slot) {
        return format!("{tag}: Press key / btn...");
    }
    let val = format_binding_slot(settings, action, slot);
    format!("{tag}: {val}")
}

fn style_binding_button(btn: &mut Gd<Button>, is_listening: bool, is_slot_focused: bool) {
    style_compact_button(btn);
    if is_listening {
        btn.add_theme_color_override("font_color", TEXT_GOLD);
    } else if is_slot_focused {
        btn.add_theme_color_override("font_color", TEXT_CYAN);
    } else {
        btn.add_theme_color_override("font_color", TEXT_WHITE);
    }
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
    let pad_x = (if is_drawer { 9.0 } else { 12.0 }) * eff_scale;
    let pad_y = (if is_drawer { 5.0 } else { 6.0 }) * eff_scale;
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
                    let (mut minus, mut plus) = make_stepper_pair(idx, &tip, font_btn, owner, desc);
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
                    let (mut minus, mut plus) = make_stepper_pair(idx, &tip, font_btn, owner, desc);
                    minus.set_disabled(count <= 1);
                    plus.set_disabled(count <= 1);
                    hbox.add_child(&minus);

                    let pill = ChoicePill::create(&row.value, eff_scale);
                    hbox.add_child(pill.root());
                    hbox.add_child(&plus);

                    RowControlVisual::Cycle { pill, minus, plus }
                }
                RowControl::Step => {
                    let (minus, plus) = make_stepper_pair(idx, "", font_btn, owner, desc);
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
                    );
                    hbox.add_child(&button);

                    RowControlVisual::Toggle { pill }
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
                    );
                    hbox.add_child(&primary);
                    hbox.add_child(&secondary);

                    RowControlVisual::Binding {
                        action,
                        primary,
                        secondary,
                    }
                }
                RowControl::ActionTrigger => {
                    let mut pill = ChoicePill::create(&row.value, eff_scale);
                    pill.set_visible(row.value == "Active");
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
                    );
                    hbox.add_child(&button);

                    RowControlVisual::ActionTrigger { pill, button }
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
                );
                btn.set_disabled(row.is_default);
                hbox.add_child(&btn);
                Some(btn)
            };

            let mut panel = compact_card(&hbox, pad_x, pad_y, BORDER_GLASS);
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
                pad_x,
                pad_y,
            });
        }
    }

    (visuals, deadzone_meter)
}

/// Synchronizes all row controls, default markers, focus highlight, and binding
/// slots completely in place without destroying or recreating child nodes.
pub(crate) fn sync_rows_in_place(
    visuals: &mut [RowVisual],
    rows: &[OptionRow],
    settings: &PlayerSettings,
    focused_row: usize,
    focused_slot: BindingSlot,
    listening: Option<&(String, BindingSlot)>,
    scale: f32,
) {
    for (idx, (vis, row)) in visuals.iter_mut().zip(rows.iter()).enumerate() {
        let is_focused = idx == focused_row;
        apply_row_card_style(&mut vis.panel, is_focused, vis.pad_x, vis.pad_y);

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
            (RowControlVisual::Toggle { pill }, RowControl::Toggle(enabled)) => {
                pill.set_enabled(enabled);
            }
            (
                RowControlVisual::Binding {
                    action,
                    primary,
                    secondary,
                },
                RowControl::Binding { .. },
            ) => {
                let p_listen =
                    listening.is_some_and(|(a, s)| a == *action && *s == BindingSlot::Primary);
                let s_listen =
                    listening.is_some_and(|(a, s)| a == *action && *s == BindingSlot::Secondary);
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
                style_binding_button(
                    primary,
                    p_listen,
                    is_focused && focused_slot == BindingSlot::Primary,
                );
                style_binding_button(
                    secondary,
                    s_listen,
                    is_focused && focused_slot == BindingSlot::Secondary,
                );
            }
            (RowControlVisual::ActionTrigger { pill, button }, RowControl::ActionTrigger) => {
                let active = row.value == "Active";
                pill.set_text(&row.value);
                pill.set_visible(active);
                pill.set_accent(active, scale);
                button.set_disabled(active && !row.label.contains("Reset"));
            }
            _ => {}
        }

        if let Some(reset_btn) = vis.reset_btn.as_mut() {
            reset_btn.set_disabled(row.is_default);
        }
    }
}
