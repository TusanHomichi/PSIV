//! Option tab strip, option row card widgets, and Controls deadzone meter.

use bevy::prelude::*;
use bevy::ui::RelativeCursorPosition;
use psiv_data::settings::{BindingSlot, PlayerSettings};
use psiv_shell::options_model::{
    OptionRow, OptionsTab, RowControl, format_binding_slot, sections_for_tab,
};
use psiv_shell::options_rebind::stick_exceeds_deadzone;

use super::{
    OptionsBindingSlotButton, OptionsBindingSlotLabel, OptionsDeadzoneFill, OptionsDeadzoneLabel,
    OptionsDeadzoneMarker, OptionsRowButton, OptionsRowLabel, OptionsRowModifiedDot,
    OptionsRowStepButton, OptionsRowValueText, OptionsSliderFill, OptionsState, OptionsTabButton,
    OptionsTabLabel, OptionsTogglePill, OptionsToggleText,
};
use crate::shell::font::ShellFont;
use crate::shell::theme::{
    BORDER_FOCUS, BORDER_GLASS, BORDER_SUBTLE, GLASS_SURFACE, GLASS_SURFACE_DEEP,
    GLASS_SURFACE_FOCUS, OverlayBounds, PILL_OFF_BG, PILL_ON_BG, TEXT_CYAN, TEXT_GOLD, TEXT_MUTED,
    TEXT_WHITE, TRACK_BG, pause_drawer_scale, scaled_border_width, scaled_font, scaled_radius,
    ui_scale_factor,
};
use crate::shell::widgets::{ShellFadeColor, menu_row_style, spawn_section_header, text_bundle};

pub(super) fn effective_scale(viewport: Vec2, settings: &PlayerSettings, is_drawer: bool) -> f32 {
    if is_drawer {
        pause_drawer_scale(viewport, settings.graphics.ui_scale_pct)
    } else {
        let base = ui_scale_factor(viewport.y, settings.graphics.ui_scale_pct);
        let bounds = OverlayBounds::for_viewport(viewport, false);
        base.min((bounds.panel_rect.width / 640.0).max(0.80))
    }
}

pub(super) fn tab_colors(active: bool) -> (BackgroundColor, BorderColor, Color) {
    if active {
        (
            BackgroundColor(GLASS_SURFACE_FOCUS),
            BorderColor::all(BORDER_FOCUS),
            TEXT_GOLD,
        )
    } else {
        (
            BackgroundColor(GLASS_SURFACE),
            BorderColor::all(BORDER_SUBTLE),
            TEXT_MUTED,
        )
    }
}

pub(super) fn slot_style(
    listening: bool,
    focused: bool,
    modified: bool,
    scale: f32,
) -> (Val, BackgroundColor, BorderColor, Color) {
    let bw = Val::Px(scaled_border_width(
        if focused || listening { 2 } else { 1 },
        scale,
    ));
    if listening {
        (
            bw,
            BackgroundColor(GLASS_SURFACE_FOCUS),
            BorderColor::all(TEXT_CYAN),
            TEXT_CYAN,
        )
    } else if focused {
        (
            bw,
            BackgroundColor(GLASS_SURFACE_FOCUS),
            BorderColor::all(BORDER_FOCUS),
            TEXT_GOLD,
        )
    } else if modified {
        (
            bw,
            BackgroundColor(GLASS_SURFACE),
            BorderColor::all(BORDER_GLASS),
            TEXT_WHITE,
        )
    } else {
        (
            bw,
            BackgroundColor(GLASS_SURFACE_DEEP),
            BorderColor::all(BORDER_SUBTLE),
            TEXT_MUTED,
        )
    }
}

pub(super) fn slider_pct(min: u8, max: u8, value: u8) -> f32 {
    let span = f32::from(max.saturating_sub(min)).max(1.0);
    (f32::from(value.saturating_sub(min)) / span * 100.0).clamp(0.0, 100.0)
}

pub(super) fn format_deadzone_readout(
    options: &OptionsState,
    settings: &PlayerSettings,
) -> (f32, Color, String) {
    let stick_pct = (options.deadzone_stick_mag * 100.0).clamp(0.0, 100.0);
    let active =
        stick_exceeds_deadzone(options.deadzone_stick_mag, 0.0, settings.input.deadzone_pct);
    let fill_color = if active { TEXT_GOLD } else { PILL_ON_BG };
    let readout = if options.gamepad_connected {
        format!(
            "Live Stick: {:>3}% / Threshold {}%",
            stick_pct.round() as u32,
            settings.input.deadzone_pct
        )
    } else {
        format!(
            "No Gamepad Connected (Threshold {}%)",
            settings.input.deadzone_pct
        )
    };
    (stick_pct, fill_color, readout)
}

fn spawn_step_button(
    parent: &mut ChildSpawnerCommands,
    row: usize,
    delta: i32,
    label: &str,
    font: &ShellFont,
    scale: f32,
) {
    let bw = scaled_border_width(1, scale);
    let rad = scaled_radius(5.0, scale);
    parent
        .spawn((
            OptionsRowStepButton { row, delta },
            RelativeCursorPosition::default(),
            Node {
                padding: UiRect::axes(
                    Val::Px((7.0 * scale).round()),
                    Val::Px((2.0 * scale).round()),
                ),
                border: UiRect::all(Val::Px(bw)),
                border_radius: BorderRadius::all(Val::Px(rad)),
                ..default()
            },
            BackgroundColor(GLASS_SURFACE_DEEP),
            BorderColor::all(BORDER_GLASS),
            ShellFadeColor::surface(GLASS_SURFACE_DEEP, BORDER_GLASS),
        ))
        .with_child(text_bundle(label, font, scaled_font(12, scale), TEXT_WHITE));
}

fn spawn_row_control(
    parent: &mut ChildSpawnerCommands,
    idx: usize,
    row: &OptionRow,
    settings: &PlayerSettings,
    options: &OptionsState,
    font: &ShellFont,
    scale: f32,
) {
    let focused_row = options.focused_row();
    let val_size = scaled_font(12, scale);
    parent
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px((6.0 * scale).round()),
            ..default()
        })
        .with_children(|ctl| match row.control {
            RowControl::Slider {
                min, max, value, ..
            } => {
                spawn_step_button(ctl, idx, -1, "<", font, scale);
                ctl.spawn((
                    Node {
                        width: Val::Px((86.0 * scale).round()),
                        height: Val::Px((10.0 * scale).round()),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(4.0)),
                        ..default()
                    },
                    BackgroundColor(TRACK_BG),
                    BorderColor::all(BORDER_SUBTLE),
                    ShellFadeColor::surface(TRACK_BG, BORDER_SUBTLE),
                ))
                .with_child((
                    OptionsSliderFill(idx),
                    Node {
                        width: Val::Percent(slider_pct(min, max, value)),
                        height: Val::Percent(100.0),
                        border_radius: BorderRadius::all(Val::Px(3.0)),
                        ..default()
                    },
                    BackgroundColor(PILL_ON_BG),
                    ShellFadeColor::bg(PILL_ON_BG),
                ));
                spawn_step_button(ctl, idx, 1, ">", font, scale);
                ctl.spawn((
                    OptionsRowValueText(idx),
                    text_bundle(row.value.clone(), font, val_size, TEXT_CYAN),
                ));
            }
            RowControl::Toggle(on) => {
                let bg = if on { PILL_ON_BG } else { PILL_OFF_BG };
                ctl.spawn((
                    OptionsTogglePill(idx),
                    Node {
                        padding: UiRect::axes(
                            Val::Px((10.0 * scale).round()),
                            Val::Px((3.0 * scale).round()),
                        ),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(scaled_radius(10.0, scale))),
                        ..default()
                    },
                    BackgroundColor(bg),
                    BorderColor::all(BORDER_GLASS),
                    ShellFadeColor::surface(bg, BORDER_GLASS),
                ))
                .with_child((
                    OptionsToggleText(idx),
                    text_bundle(row.value.clone(), font, val_size, TEXT_WHITE),
                ));
            }
            RowControl::Cycle { .. } | RowControl::Step => {
                spawn_step_button(ctl, idx, -1, "<", font, scale);
                ctl.spawn((
                    OptionsRowValueText(idx),
                    text_bundle(row.value.clone(), font, val_size, TEXT_CYAN),
                ));
                spawn_step_button(ctl, idx, 1, ">", font, scale);
            }
            RowControl::Binding { action } => {
                for slot in [BindingSlot::Primary, BindingSlot::Secondary] {
                    let listening = options
                        .listening_rebind()
                        .is_some_and(|l| l.matches(action, slot));
                    let focused = idx == focused_row && options.binding_slot() == slot;
                    let (bw, bg, border, fg) =
                        slot_style(listening, focused, !row.is_default, scale);
                    let label = if listening {
                        format!("{}: [Press key/btn...]", slot.index() + 1)
                    } else {
                        format!(
                            "{}: {}",
                            slot.index() + 1,
                            format_binding_slot(settings, action, slot)
                        )
                    };
                    ctl.spawn((
                        OptionsBindingSlotButton { row: idx, slot },
                        RelativeCursorPosition::default(),
                        Node {
                            padding: UiRect::axes(
                                Val::Px((8.0 * scale).round()),
                                Val::Px((3.0 * scale).round()),
                            ),
                            border: UiRect::all(bw),
                            border_radius: BorderRadius::all(Val::Px(scaled_radius(5.0, scale))),
                            ..default()
                        },
                        bg,
                        border,
                        ShellFadeColor::surface(bg.0, border.top),
                    ))
                    .with_child((
                        OptionsBindingSlotLabel { row: idx, slot },
                        text_bundle(label, font, val_size, fg),
                    ));
                }
            }
            RowControl::ActionTrigger => {
                ctl.spawn((
                    OptionsRowValueText(idx),
                    text_bundle(row.value.clone(), font, val_size, TEXT_CYAN),
                ));
            }
        });
}

fn spawn_deadzone_meter(
    parent: &mut ChildSpawnerCommands,
    settings: &PlayerSettings,
    options: &OptionsState,
    font: &ShellFont,
    scale: f32,
) {
    let threshold_pct = f32::from(settings.input.deadzone_pct);
    let (stick_pct, fill_color, readout) = format_deadzone_readout(options, settings);
    parent
        .spawn((
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px((10.0 * scale).round()),
                padding: UiRect::axes(
                    Val::Px((12.0 * scale).round()),
                    Val::Px((6.0 * scale).round()),
                ),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(scaled_radius(6.0, scale))),
                ..default()
            },
            BackgroundColor(GLASS_SURFACE_DEEP),
            BorderColor::all(BORDER_SUBTLE),
            ShellFadeColor::surface(GLASS_SURFACE_DEEP, BORDER_SUBTLE),
        ))
        .with_children(|bar| {
            bar.spawn((
                Node {
                    flex_grow: 1.0,
                    height: Val::Px((10.0 * scale).round()),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(4.0)),
                    ..default()
                },
                BackgroundColor(TRACK_BG),
                BorderColor::all(BORDER_GLASS),
                ShellFadeColor::surface(TRACK_BG, BORDER_GLASS),
            ))
            .with_children(|track| {
                track.spawn((
                    OptionsDeadzoneFill,
                    Node {
                        width: Val::Percent(stick_pct),
                        height: Val::Percent(100.0),
                        border_radius: BorderRadius::all(Val::Px(3.0)),
                        ..default()
                    },
                    BackgroundColor(fill_color),
                    ShellFadeColor::bg(fill_color),
                ));
                track.spawn((
                    OptionsDeadzoneMarker,
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Percent(threshold_pct.clamp(0.0, 99.0)),
                        top: Val::Px(-1.0),
                        width: Val::Px(2.0),
                        height: Val::Px((12.0 * scale).round()),
                        ..default()
                    },
                    BackgroundColor(TEXT_WHITE),
                    ShellFadeColor::bg(TEXT_WHITE),
                ));
            });
            bar.spawn((
                OptionsDeadzoneLabel,
                text_bundle(readout, font, scaled_font(11, scale), TEXT_MUTED),
            ));
        });
}

pub(super) fn rebuild_tabs(
    parent: &mut ChildSpawnerCommands,
    active_tab: OptionsTab,
    font: &ShellFont,
    scale: f32,
) {
    let bw = scaled_border_width(1, scale);
    let rad = scaled_radius(6.0, scale);
    for &tab in OptionsTab::ALL {
        let (bg, border, fg) = tab_colors(tab == active_tab);
        parent
            .spawn((
                OptionsTabButton(tab),
                RelativeCursorPosition::default(),
                Node {
                    flex_grow: 1.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(
                        Val::Px((10.0 * scale).round()),
                        Val::Px((6.0 * scale).round()),
                    ),
                    border: UiRect::all(Val::Px(bw)),
                    border_radius: BorderRadius::all(Val::Px(rad)),
                    ..default()
                },
                bg,
                border,
                ShellFadeColor::surface(bg.0, border.top),
            ))
            .with_child((
                OptionsTabLabel,
                text_bundle(tab.label(), font, scaled_font(13, scale), fg),
            ));
    }
}

pub(super) fn rebuild_rows(
    parent: &mut ChildSpawnerCommands,
    rows: &[OptionRow],
    settings: &PlayerSettings,
    options: &OptionsState,
    font: &ShellFont,
    scale: f32,
) {
    let focused_row = options.focused_row();
    let sections = sections_for_tab(rows);
    for section in sections {
        spawn_section_header(parent, section.title, font, scale);
        for offset in 0..section.row_count {
            let idx = section.start_row + offset;
            let row = &rows[idx];
            let (mut node, bg, border, fg) = menu_row_style(idx == focused_row, scale);
            node.justify_content = JustifyContent::SpaceBetween;
            node.column_gap = Val::Px((10.0 * scale).round());
            node.padding = UiRect::axes(
                Val::Px((12.0 * scale).round()),
                Val::Px((7.0 * scale).round()),
            );
            parent
                .spawn((
                    OptionsRowButton(idx),
                    RelativeCursorPosition::default(),
                    node,
                    bg,
                    border,
                    ShellFadeColor::surface(bg.0, border.top),
                ))
                .with_children(|card| {
                    card.spawn(Node {
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px((4.0 * scale).round()),
                        ..default()
                    })
                    .with_children(|left| {
                        left.spawn((
                            OptionsRowLabel(idx),
                            text_bundle(row.label.clone(), font, scaled_font(13, scale), fg),
                        ));
                        left.spawn((
                            OptionsRowModifiedDot(idx),
                            text_bundle(
                                if row.is_default { "" } else { "*" },
                                font,
                                scaled_font(13, scale),
                                TEXT_GOLD,
                            ),
                        ));
                    });
                    spawn_row_control(card, idx, row, settings, options, font, scale);
                });
            if options.tab() == OptionsTab::Controls && row.label == "Analog Deadzone" {
                spawn_deadzone_meter(parent, settings, options, font, scale);
            }
        }
    }
}
