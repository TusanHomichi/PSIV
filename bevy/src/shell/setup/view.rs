//! View construction and incremental UI synchronization for [`super::SetupState`].

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use psiv_shell::pack_setup::introduction;
use psiv_shell::pack_setup_scan::SetupLayoutMetrics;

use super::super::font::ShellFont;
use super::super::nav::PromptAction;
use super::super::pause_drawer::ShellState;
use super::super::theme::{
    BORDER_FOCUS, BORDER_GLASS, GLASS_PANEL_BG, GLASS_SURFACE, TEXT_BODY, TEXT_CYAN, TEXT_ERROR,
    TEXT_GOLD, TEXT_MUTED, TEXT_WHITE, TRACK_BG, scaled_border_width, scaled_font, scaled_radius,
    ui_scale_factor,
};
use super::super::widgets::{
    despawn_children, divider_node, menu_row_style, spawn_prompt_footer, text_bundle,
};
use super::{
    DEFAULT_VIEWPORT, SetupAction, SetupActionButton, SetupActionLabel, SetupContentHost,
    SetupOverlayRoot, SetupProgressFill, SetupProgressTrack, SetupScreenMode, SetupState,
    SetupStatusText,
};

type TrackFilter = (
    With<SetupProgressTrack>,
    Without<SetupOverlayRoot>,
    Without<SetupContentHost>,
);
type FillFilter = (
    With<SetupProgressFill>,
    Without<SetupOverlayRoot>,
    Without<SetupContentHost>,
    Without<SetupProgressTrack>,
);
type StatusFilter = (
    With<SetupStatusText>,
    Without<SetupOverlayRoot>,
    Without<SetupContentHost>,
    Without<SetupProgressTrack>,
    Without<SetupProgressFill>,
);
type BtnFilter = (
    Without<SetupOverlayRoot>,
    Without<SetupContentHost>,
    Without<SetupProgressTrack>,
    Without<SetupProgressFill>,
    Without<SetupStatusText>,
);
type BtnLabelFilter = (
    Without<SetupOverlayRoot>,
    Without<SetupContentHost>,
    Without<SetupProgressTrack>,
    Without<SetupProgressFill>,
    Without<SetupStatusText>,
    Without<SetupActionButton>,
);

#[derive(SystemParam)]
pub(super) struct SetupSyncUi<'w, 's> {
    root_q: Query<'w, 's, &'static mut Node, With<SetupOverlayRoot>>,
    content_q: Query<'w, 's, Entity, (With<SetupContentHost>, Without<SetupOverlayRoot>)>,
    track_q: Query<'w, 's, &'static mut Node, TrackFilter>,
    fill_q: Query<'w, 's, &'static mut Node, FillFilter>,
    status_q: Query<'w, 's, (&'static mut Node, &'static mut Text), StatusFilter>,
    btn_q: Query<
        'w,
        's,
        (
            &'static SetupActionButton,
            &'static mut Node,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        BtnFilter,
    >,
    btn_label_q: Query<'w, 's, (&'static SetupActionLabel, &'static mut TextColor), BtnLabelFilter>,
}

fn spawn_action_buttons(
    parent: &mut ChildSpawnerCommands,
    actions: &[(SetupAction, String)],
    selected: usize,
    font: &ShellFont,
    scale: f32,
) {
    parent
        .spawn(Node {
            width: Val::Percent(100.0),
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            justify_content: JustifyContent::Center,
            column_gap: Val::Px((10.0 * scale).round()),
            row_gap: Val::Px((8.0 * scale).round()),
            ..default()
        })
        .with_children(|row| {
            for (idx, (_, label)) in actions.iter().enumerate() {
                let focused = idx == selected;
                let (mut btn_node, bg, border, fg) = menu_row_style(focused, scale);
                btn_node.width = Val::Auto;
                btn_node.padding = UiRect::axes(
                    Val::Px((14.0 * scale).round()),
                    Val::Px((8.0 * scale).round()),
                );
                row.spawn((
                    SetupActionButton(idx),
                    bevy::ui::RelativeCursorPosition::default(),
                    btn_node,
                    bg,
                    border,
                ))
                .with_child((
                    SetupActionLabel(idx),
                    text_bundle(label.clone(), font, scaled_font(14, scale), fg),
                ));
            }
        });
}

fn rebuild_setup_content(
    commands: &mut Commands,
    host_entity: Entity,
    setup: &SetupState,
    font: &ShellFont,
    viewport: Vec2,
) {
    let layout = SetupLayoutMetrics::for_viewport(viewport.x, viewport.y);
    let scale = ui_scale_factor(viewport.y, setup.ui_scale_pct);
    let compact = layout.compact;
    let bw = scaled_border_width(1, scale);
    let rad = scaled_radius(10.0, scale);
    let pad_x = (layout.panel_pad_x * scale.max(1.0)).round().min(72.0);
    let pad_y = (layout.panel_pad_y * scale.max(1.0)).round().min(48.0);
    let col_w = layout.column_width.min((viewport.x - 40.0).max(260.0));
    let actions = setup.visible_actions();
    let selected = setup.selected.min(actions.len().saturating_sub(1));

    commands.entity(host_entity).with_children(|root| {
        let mut stack = root.spawn(Node {
            width: Val::Percent(100.0),
            padding: UiRect::all(Val::Px(layout.outer_margin as f32)),
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            row_gap: Val::Px(if compact { 10.0 } else { 18.0 }),
            ..default()
        });
        stack.with_children(|col_outer| {
            // Top nameplate box.
            col_outer
                .spawn((
                    Node {
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        row_gap: Val::Px(if compact { 2.0 } else { 4.0 }),
                        padding: UiRect::axes(
                            Val::Px(if compact { 22.0 } else { 36.0 }),
                            Val::Px(if compact { 8.0 } else { 14.0 }),
                        ),
                        border: UiRect::all(Val::Px(bw)),
                        border_radius: BorderRadius::all(Val::Px(rad)),
                        ..default()
                    },
                    BackgroundColor(GLASS_PANEL_BG),
                    BorderColor::all(BORDER_GLASS),
                ))
                .with_children(|header| {
                    header.spawn(text_bundle(
                        "PHANTASY STAR IV",
                        font,
                        scaled_font(if compact { 22 } else { 28 }, scale),
                        TEXT_GOLD,
                    ));
                    let subtitle = match setup.mode() {
                        SetupScreenMode::ModError { view, .. } => view.subtitle.as_str(),
                        _ => "NATIVE ENGINE  ·  FIRST-RUN SETUP",
                    };
                    header.spawn(text_bundle(
                        subtitle,
                        font,
                        scaled_font(if compact { 11 } else { 13 }, scale),
                        TEXT_CYAN,
                    ));
                });

            // Main Slate-Indigo Glass panel.
            col_outer
                .spawn((
                    Node {
                        width: Val::Px(col_w),
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        row_gap: Val::Px(if compact { 10.0 } else { 14.0 }),
                        padding: UiRect::axes(Val::Px(pad_x), Val::Px(pad_y)),
                        border: UiRect::all(Val::Px(bw)),
                        border_radius: BorderRadius::all(Val::Px(rad)),
                        ..default()
                    },
                    BackgroundColor(GLASS_PANEL_BG),
                    BorderColor::all(BORDER_GLASS),
                ))
                .with_children(|card| match setup.mode() {
                    SetupScreenMode::Hidden => {}
                    SetupScreenMode::PackSetup {
                        install,
                        pack,
                        overridden,
                        problem,
                        building,
                        progress_pct,
                        status,
                        ..
                    } => {
                        card.spawn(text_bundle(
                            "PSIV needs your copy of the game",
                            font,
                            scaled_font(if compact { 17 } else { 22 }, scale),
                            TEXT_WHITE,
                        ));
                        card.spawn(divider_node(scale));
                        let installed = install.user_data().is_some();
                        card.spawn(text_bundle(
                            introduction(pack, problem.as_deref(), installed, *overridden),
                            font,
                            scaled_font(if compact { 12 } else { 14 }, scale),
                            TEXT_BODY,
                        ));
                        spawn_action_buttons(card, &actions, selected, font, scale);
                        card.spawn((
                            SetupProgressTrack,
                            Node {
                                width: Val::Px(layout.progress_width.min(col_w - 24.0)),
                                height: Val::Px(12.0),
                                display: if *building {
                                    Display::Flex
                                } else {
                                    Display::None
                                },
                                border: UiRect::all(Val::Px(1.0)),
                                border_radius: BorderRadius::all(Val::Px(4.0)),
                                ..default()
                            },
                            BackgroundColor(TRACK_BG),
                            BorderColor::all(BORDER_GLASS),
                        ))
                        .with_child((
                            SetupProgressFill,
                            Node {
                                width: Val::Percent(progress_pct.unwrap_or(5.0).clamp(0.0, 100.0)),
                                height: Val::Percent(100.0),
                                ..default()
                            },
                            BackgroundColor(BORDER_FOCUS),
                        ));
                        card.spawn((
                            SetupStatusText,
                            Node {
                                display: if status.is_empty() {
                                    Display::None
                                } else {
                                    Display::Flex
                                },
                                ..default()
                            },
                            text_bundle(
                                status.clone(),
                                font,
                                scaled_font(if compact { 12 } else { 14 }, scale),
                                TEXT_CYAN,
                            ),
                        ));
                        card.spawn(text_bundle(
                            "Accepts the unheadered US Genesis / Mega Drive ROM (.md / .bin / .gen / .rom / .smd), \
                             drop a file onto this window, or launch the MIT zero-ROM Sandbox pack.",
                            font,
                            scaled_font(if compact { 11 } else { 13 }, scale),
                            TEXT_MUTED,
                        ));
                        spawn_prompt_footer(
                            card,
                            setup.glyphs,
                            &[
                                (PromptAction::Navigate, "Move"),
                                (PromptAction::Confirm, "Select"),
                            ],
                            font,
                            scale,
                        );
                    }
                    SetupScreenMode::ModError { view, status } => {
                        card.spawn(text_bundle(
                            view.headline.clone(),
                            font,
                            scaled_font(if compact { 17 } else { 22 }, scale),
                            TEXT_ERROR,
                        ));
                        card.spawn(divider_node(scale));
                        card.spawn((
                            Node {
                                width: Val::Percent(100.0),
                                flex_direction: FlexDirection::Column,
                                row_gap: Val::Px(6.0),
                                padding: UiRect::axes(Val::Px(14.0), Val::Px(10.0)),
                                border: UiRect::all(Val::Px(1.0)),
                                border_radius: BorderRadius::all(Val::Px(6.0)),
                                ..default()
                            },
                            BackgroundColor(GLASS_SURFACE),
                            BorderColor::all(BORDER_GLASS),
                        ))
                        .with_children(|det| {
                            det.spawn(text_bundle(
                                format!("Mod: {}", view.mod_label),
                                font,
                                scaled_font(14, scale),
                                TEXT_GOLD,
                            ));
                            det.spawn(text_bundle(
                                format!("File: {}", view.file_label),
                                font,
                                scaled_font(14, scale),
                                TEXT_CYAN,
                            ));
                            det.spawn(text_bundle(
                                view.detail.clone(),
                                font,
                                scaled_font(13, scale),
                                TEXT_WHITE,
                            ));
                        });
                        card.spawn(text_bundle(
                            view.recovery_hint.clone(),
                            font,
                            scaled_font(13, scale),
                            TEXT_MUTED,
                        ));
                        spawn_action_buttons(card, &actions, selected, font, scale);
                        let status_str = status.as_deref().unwrap_or("");
                        card.spawn((
                            SetupStatusText,
                            Node {
                                display: if status_str.is_empty() {
                                    Display::None
                                } else {
                                    Display::Flex
                                },
                                ..default()
                            },
                            text_bundle(status_str, font, scaled_font(13, scale), TEXT_ERROR),
                        ));
                        spawn_prompt_footer(
                            card,
                            setup.glyphs,
                            &[
                                (PromptAction::Navigate, "Move"),
                                (PromptAction::Confirm, "Select Action"),
                            ],
                            font,
                            scale,
                        );
                    }
                });
        });
    });
}

pub(super) fn sync_setup_ui_system(
    mut commands: Commands,
    windows: Query<&Window, With<PrimaryWindow>>,
    font: Res<ShellFont>,
    shell: Res<ShellState>,
    children_q: Query<&Children>,
    mut setup: ResMut<SetupState>,
    mut ui: SetupSyncUi<'_, '_>,
) {
    setup.sync_from_settings(shell.settings());

    let visible = setup.is_visible();
    for mut root_node in &mut ui.root_q {
        root_node.display = if visible {
            Display::Flex
        } else {
            Display::None
        };
    }

    if !visible {
        if setup.dirty_layout {
            setup.dirty_layout = false;
            for host_entity in &ui.content_q {
                despawn_children(&mut commands, children_q.get(host_entity).ok());
            }
        }
        return;
    }

    let viewport = windows
        .single()
        .map_or(DEFAULT_VIEWPORT, |w| w.resolution.size());
    if (viewport - setup.last_viewport).length_squared() > 0.5 {
        setup.last_viewport = viewport;
        setup.dirty_layout = true;
    }

    if setup.dirty_layout {
        setup.dirty_layout = false;
        setup.dirty_focus = false;
        setup.dirty_status = false;
        for host_entity in &ui.content_q {
            despawn_children(&mut commands, children_q.get(host_entity).ok());
            rebuild_setup_content(&mut commands, host_entity, &setup, &font, viewport);
        }
        return;
    }

    if setup.dirty_focus {
        setup.dirty_focus = false;
        let selected = setup.selected;
        let scale = ui_scale_factor(viewport.y, setup.ui_scale_pct);
        for (btn, mut btn_node, mut bg, mut border) in &mut ui.btn_q {
            let focused = btn.0 == selected;
            let (next_node, next_bg, next_border, _) = menu_row_style(focused, scale);
            btn_node.border = next_node.border;
            *bg = next_bg;
            *border = next_border;
        }
        for (label, mut color) in &mut ui.btn_label_q {
            color.0 = if label.0 == selected {
                TEXT_GOLD
            } else {
                TEXT_WHITE
            };
        }
    }

    if setup.dirty_status {
        setup.dirty_status = false;
        let (building, pct, status_text) = match setup.mode() {
            SetupScreenMode::Hidden => (false, None, ""),
            SetupScreenMode::PackSetup {
                building,
                progress_pct,
                status,
                ..
            } => (*building, *progress_pct, status.as_str()),
            SetupScreenMode::ModError { status, .. } => {
                (false, None, status.as_deref().unwrap_or(""))
            }
        };
        for mut track in &mut ui.track_q {
            track.display = if building {
                Display::Flex
            } else {
                Display::None
            };
        }
        for mut fill in &mut ui.fill_q {
            fill.width = Val::Percent(pct.unwrap_or(5.0).clamp(0.0, 100.0));
        }
        for (mut node, mut text) in &mut ui.status_q {
            node.display = if status_text.is_empty() {
                Display::None
            } else {
                Display::Flex
            };
            text.0 = status_text.to_owned();
        }
    }
}
