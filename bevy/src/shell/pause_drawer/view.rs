//! Layout rebuilds, in-place focus styling, legend scrolling, and subtree
//! opacity fading for the Pause / System drawer.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui::RelativeCursorPosition;
use bevy::window::PrimaryWindow;
use psiv_shell::pause_model::{PauseView, format_controls_legend};

use super::{
    PauseBackButton, PauseConfirmButton, PauseDescriptionText, PauseDrawerBody, PauseDrawerFooter,
    PauseDrawerPanel, PauseDrawerRoot, PauseLegendScroll, PauseMenuButton, PauseRowLabel,
    ShellState,
};
use crate::shell::font::ShellFont;
use crate::shell::nav::PromptAction;
use crate::shell::theme::{
    BORDER_FOCUS, BORDER_GLASS, GLASS_SURFACE, OverlayBounds, SCRIM_DRAWER, TEXT_CYAN, TEXT_ERROR,
    TEXT_GOLD, TEXT_WHITE, pause_drawer_scale, scaled_border_width, scaled_font, scaled_radius,
};
use crate::shell::widgets::{
    ShellFadeColor, description_box_node, divider_node, menu_row_style, spawn_prompt_footer,
    text_bundle,
};

type ScrimQueryItem<'a> = (&'a mut Node, &'a mut BackgroundColor);
type PanelNodeFilter = (With<PauseDrawerPanel>, Without<PauseDrawerRoot>);
type BodyFilter = (
    With<PauseDrawerBody>,
    Without<PauseDrawerRoot>,
    Without<PauseDrawerPanel>,
);
type FooterFilter = (
    With<PauseDrawerFooter>,
    Without<PauseDrawerRoot>,
    Without<PauseDrawerPanel>,
    Without<PauseDrawerBody>,
);
type MenuRowItem<'a> = (
    &'a PauseMenuButton,
    &'a mut Node,
    &'a mut ShellFadeColor,
    Option<&'a Children>,
);
type MenuRowFilter = (
    Without<PauseDrawerRoot>,
    Without<PauseDrawerPanel>,
    Without<PauseDrawerBody>,
    Without<PauseDrawerFooter>,
);
type ConfirmRowItem<'a> = (
    &'a PauseConfirmButton,
    &'a mut Node,
    &'a mut ShellFadeColor,
    Option<&'a Children>,
);
type ConfirmRowFilter = (
    Without<PauseDrawerRoot>,
    Without<PauseDrawerPanel>,
    Without<PauseDrawerBody>,
    Without<PauseDrawerFooter>,
    Without<PauseMenuButton>,
);
type RowLabelFilter = (
    With<PauseRowLabel>,
    Without<PauseMenuButton>,
    Without<PauseConfirmButton>,
);
type DescFilter = (
    With<PauseDescriptionText>,
    Without<PauseMenuButton>,
    Without<PauseConfirmButton>,
    Without<PauseRowLabel>,
);
type FadeTargetItem<'a> = (
    &'a ShellFadeColor,
    Option<&'a mut BackgroundColor>,
    Option<&'a mut BorderColor>,
    Option<&'a mut TextColor>,
);

/// Bundled disjoint UI queries used by [`sync_pause_drawer_system`].
#[derive(SystemParam)]
pub(super) struct PauseDrawerUi<'w, 's> {
    root_q: Query<'w, 's, ScrimQueryItem<'static>, With<PauseDrawerRoot>>,
    panel_q: Query<'w, 's, &'static mut Node, PanelNodeFilter>,
    body_q: Query<'w, 's, (Entity, &'static mut Node, Option<&'static Children>), BodyFilter>,
    footer_q: Query<'w, 's, (Entity, &'static mut Node, Option<&'static Children>), FooterFilter>,
    menu_rows_q: Query<'w, 's, MenuRowItem<'static>, MenuRowFilter>,
    confirm_rows_q: Query<'w, 's, ConfirmRowItem<'static>, ConfirmRowFilter>,
    row_labels_q: Query<'w, 's, &'static mut ShellFadeColor, RowLabelFilter>,
    desc_q: Query<'w, 's, (&'static mut Text, &'static mut ShellFadeColor), DescFilter>,
    legend_scroll_q: Query<
        'w,
        's,
        (&'static mut ScrollPosition, &'static ComputedNode),
        With<PauseLegendScroll>,
    >,
}

fn despawn_existing_children(commands: &mut Commands, children: Option<&Children>) {
    if let Some(children) = children {
        for child in children.iter() {
            commands.entity(child).despawn();
        }
    }
}

fn pause_description(shell: &ShellState) -> &str {
    shell
        .status_notice
        .as_deref()
        .unwrap_or_else(|| match shell.pause.view {
            PauseView::Menu => shell.pause.selected_item().description(),
            PauseView::ControlsLegend => {
                "Active key and controller mappings (Up/Down scrolls, Esc/Back returns)."
            }
            PauseView::ConfirmReturnToTitle => {
                "Confirm returning to Title Screen or Cancel to keep playing."
            }
        })
}

fn rebuild_pause_body(
    parent: &mut ChildSpawnerCommands,
    shell: &ShellState,
    font: &ShellFont,
    scale: f32,
) {
    let subtitle = if shell.pause.on_title {
        "TITLE SCREEN SHELL"
    } else {
        "GAME PAUSED"
    };
    let heading = match shell.pause.view {
        PauseView::Menu => {
            if shell.pause.on_title {
                "SYSTEM"
            } else {
                "PAUSED"
            }
        }
        PauseView::ControlsLegend => "CONTROLS LEGEND",
        PauseView::ConfirmReturnToTitle => "RETURN TO TITLE",
    };

    parent.spawn(text_bundle(
        subtitle,
        font,
        scaled_font(11, scale),
        TEXT_CYAN,
    ));
    parent.spawn(text_bundle(
        heading,
        font,
        scaled_font(22, scale),
        TEXT_GOLD,
    ));
    parent.spawn(divider_node(scale));

    match shell.pause.view {
        PauseView::Menu => {
            parent
                .spawn(Node {
                    width: Val::Percent(100.0),
                    flex_grow: 1.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px((8.0 * scale).round()),
                    ..default()
                })
                .with_children(|col| {
                    for (idx, item) in shell.pause.items().into_iter().enumerate() {
                        let (node, bg, border, fg) =
                            menu_row_style(idx == shell.pause.selected, scale);
                        let fade = ShellFadeColor::surface(bg.0, border.top);
                        col.spawn((
                            PauseMenuButton(idx),
                            RelativeCursorPosition::default(),
                            node,
                            bg,
                            border,
                            fade,
                        ))
                        .with_child((
                            PauseRowLabel,
                            text_bundle(item.label(), font, scaled_font(15, scale), fg),
                        ));
                    }
                });
        }
        PauseView::ControlsLegend => {
            let legend =
                format_controls_legend(&shell.settings, shell.settings.input.controller_glyphs);
            let font_sz = scaled_font(12, scale);
            let row_bw = scaled_border_width(1, scale);
            let row_radius = scaled_radius(6.0, scale);
            parent
                .spawn((
                    PauseLegendScroll,
                    Node {
                        width: Val::Percent(100.0),
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_height: Val::Px(0.0),
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px((6.0 * scale).round()),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition(Vec2::new(0.0, shell.legend_scroll_y)),
                ))
                .with_children(|list| {
                    for (action, binding) in legend {
                        list.spawn((
                            Node {
                                width: Val::Percent(100.0),
                                flex_direction: FlexDirection::Row,
                                justify_content: JustifyContent::SpaceBetween,
                                column_gap: Val::Px((8.0 * scale).round()),
                                padding: UiRect::axes(
                                    Val::Px((9.0 * scale).round()),
                                    Val::Px((5.0 * scale).round()),
                                ),
                                border: UiRect::all(Val::Px(row_bw)),
                                border_radius: BorderRadius::all(Val::Px(row_radius)),
                                ..default()
                            },
                            BackgroundColor(GLASS_SURFACE),
                            BorderColor::all(BORDER_GLASS),
                            ShellFadeColor::surface(GLASS_SURFACE, BORDER_GLASS),
                        ))
                        .with_children(|row| {
                            row.spawn(text_bundle(action, font, font_sz, TEXT_WHITE));
                            row.spawn(text_bundle(binding, font, font_sz, TEXT_CYAN));
                        });
                    }
                });

            let (back_node, back_bg, back_border, back_fg) = menu_row_style(true, scale);
            let back_fade = ShellFadeColor::surface(back_bg.0, back_border.top);
            parent
                .spawn((
                    PauseBackButton,
                    RelativeCursorPosition::default(),
                    back_node,
                    back_bg,
                    back_border,
                    back_fade,
                ))
                .with_child(text_bundle(
                    "Back to Pause Menu",
                    font,
                    scaled_font(14, scale),
                    back_fg,
                ));
        }
        PauseView::ConfirmReturnToTitle => {
            let bw = scaled_border_width(1, scale);
            let radius = scaled_radius(6.0, scale);
            parent
                .spawn(Node {
                    width: Val::Percent(100.0),
                    flex_grow: 1.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px((10.0 * scale).round()),
                    ..default()
                })
                .with_children(|col| {
                    col.spawn((
                        Node {
                            width: Val::Percent(100.0),
                            padding: UiRect::axes(
                                Val::Px((14.0 * scale).round()),
                                Val::Px((12.0 * scale).round()),
                            ),
                            border: UiRect::all(Val::Px(bw)),
                            border_radius: BorderRadius::all(Val::Px(radius)),
                            ..default()
                        },
                        BackgroundColor(GLASS_SURFACE),
                        BorderColor::all(BORDER_FOCUS),
                        ShellFadeColor::surface(GLASS_SURFACE, BORDER_FOCUS),
                    ))
                    .with_child(text_bundle(
                        "Return to the Title Screen?\nAny unsaved progress since your last save will be lost.",
                        font,
                        scaled_font(14, scale),
                        TEXT_ERROR,
                    ));
                    for (idx, label) in ["Keep Playing", "Return to Title"].into_iter().enumerate() {
                        let (node, bg, border, fg) =
                            menu_row_style(idx == shell.pause.confirm_selected, scale);
                        let fade = ShellFadeColor::surface(bg.0, border.top);
                        col.spawn((
                            PauseConfirmButton(idx),
                            RelativeCursorPosition::default(),
                            node,
                            bg,
                            border,
                            fade,
                        ))
                        .with_child((
                            PauseRowLabel,
                            text_bundle(label, font, scaled_font(15, scale), fg),
                        ));
                    }
                });
        }
    }

    let note_color = if shell.status_notice.is_some() {
        TEXT_GOLD
    } else {
        TEXT_WHITE
    };
    parent.spawn(description_box_node(scale)).with_child((
        PauseDescriptionText,
        text_bundle(
            pause_description(shell),
            font,
            scaled_font(12, scale),
            note_color,
        ),
    ));
}

fn sync_focus_and_notice_in_place(shell: &ShellState, ui: &mut PauseDrawerUi<'_, '_>, scale: f32) {
    for (btn, mut node, mut fade, children) in &mut ui.menu_rows_q {
        let (styled_node, bg, border, fg) = menu_row_style(btn.0 == shell.pause.selected, scale);
        node.border = styled_node.border;
        fade.bg = Some(bg.0);
        fade.border = Some(border.top);
        if let Some(children) = children {
            for child in children.iter() {
                if let Ok(mut label_fade) = ui.row_labels_q.get_mut(child) {
                    label_fade.text = Some(fg);
                }
            }
        }
    }

    for (btn, mut node, mut fade, children) in &mut ui.confirm_rows_q {
        let (styled_node, bg, border, fg) =
            menu_row_style(btn.0 == shell.pause.confirm_selected, scale);
        node.border = styled_node.border;
        fade.bg = Some(bg.0);
        fade.border = Some(border.top);
        if let Some(children) = children {
            for child in children.iter() {
                if let Ok(mut label_fade) = ui.row_labels_q.get_mut(child) {
                    label_fade.text = Some(fg);
                }
            }
        }
    }

    let desc = pause_description(shell);
    let note_color = if shell.status_notice.is_some() {
        TEXT_GOLD
    } else {
        TEXT_WHITE
    };
    for (mut text, mut fade) in &mut ui.desc_q {
        text.0 = desc.to_owned();
        fade.text = Some(note_color);
    }
}

pub(super) fn sync_pause_drawer_system(
    mut commands: Commands,
    time: Res<Time>,
    font: Res<ShellFont>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut shell: ResMut<ShellState>,
    mut ui: PauseDrawerUi<'_, '_>,
) {
    shell.transition.tick(time.delta_secs());
    let visible = shell.transition.is_visible();
    let alpha = shell.transition.eased_alpha();

    for (mut root_node, mut root_bg) in &mut ui.root_q {
        root_node.display = if visible {
            Display::Flex
        } else {
            Display::None
        };
        root_bg.0 = SCRIM_DRAWER.with_alpha(SCRIM_DRAWER.alpha() * alpha);
    }

    if !visible {
        return;
    }

    let viewport = windows
        .single()
        .map_or(Vec2::new(960.0, 672.0), |w| w.resolution.size());
    if (viewport - shell.last_viewport).length_squared() > 0.5 {
        shell.last_viewport = viewport;
        shell.dirty_layout = true;
    }

    let bounds = OverlayBounds::for_viewport(viewport, true);
    let scale = pause_drawer_scale(viewport, shell.settings.graphics.ui_scale_pct);
    let bw = scaled_border_width(1, scale);
    let slide_x = -shell.transition.slide_offset_px();
    for mut panel_node in &mut ui.panel_q {
        panel_node.left = Val::Px(slide_x);
        panel_node.width = Val::Px(bounds.panel_rect.width);
        panel_node.row_gap = Val::Px((10.0 * scale).round());
        panel_node.padding = UiRect::axes(
            Val::Px((18.0 * scale).round()),
            Val::Px((16.0 * scale).round()),
        );
        panel_node.border = UiRect::right(Val::Px(bw));
    }

    if shell.dirty_layout {
        if let Ok((body_entity, mut body_node, body_children)) = ui.body_q.single_mut() {
            body_node.row_gap = Val::Px((10.0 * scale).round());
            despawn_existing_children(&mut commands, body_children);
            commands
                .entity(body_entity)
                .with_children(|parent| rebuild_pause_body(parent, &shell, &font, scale));
        }

        if let Ok((footer_entity, mut footer_node, footer_children)) = ui.footer_q.single_mut() {
            footer_node.padding = UiRect::top(Val::Px((6.0 * scale).round()));
            despawn_existing_children(&mut commands, footer_children);
            let hints = match shell.pause.view {
                PauseView::Menu => [
                    (PromptAction::Navigate, "Move"),
                    (PromptAction::Confirm, "Select"),
                    (PromptAction::Cancel, "Resume"),
                ],
                PauseView::ControlsLegend => [
                    (PromptAction::Navigate, "Scroll"),
                    (PromptAction::Confirm, "Back"),
                    (PromptAction::Cancel, "Back"),
                ],
                PauseView::ConfirmReturnToTitle => [
                    (PromptAction::Navigate, "Move"),
                    (PromptAction::Confirm, "Confirm"),
                    (PromptAction::Cancel, "Back"),
                ],
            };
            let glyphs = shell.settings.input.controller_glyphs;
            commands.entity(footer_entity).with_children(|parent| {
                spawn_prompt_footer(parent, glyphs, &hints, &font, scale * 0.92);
            });
        }

        shell.dirty_layout = false;
        shell.dirty_focus = false;
    } else {
        for (_, mut body_node, _) in &mut ui.body_q {
            body_node.row_gap = Val::Px((10.0 * scale).round());
        }
        for (_, mut footer_node, _) in &mut ui.footer_q {
            footer_node.padding = UiRect::top(Val::Px((6.0 * scale).round()));
        }

        if shell.dirty_focus {
            sync_focus_and_notice_in_place(&shell, &mut ui, scale);
            shell.dirty_focus = false;
        }

        if shell.pause.view == PauseView::ControlsLegend {
            for (mut scroll_pos, computed) in &mut ui.legend_scroll_q {
                if !computed.is_empty() && computed.inverse_scale_factor > 0.0 {
                    let max_scroll = ((computed.content_size.y - computed.size.y)
                        * computed.inverse_scale_factor)
                        .max(0.0);
                    shell.legend_scroll_y = shell.legend_scroll_y.clamp(0.0, max_scroll);
                }
                scroll_pos.y = shell.legend_scroll_y;
            }
        }
    }
}

pub(super) fn sync_pause_fade_system(
    shell: Res<ShellState>,
    mut fade_q: Query<FadeTargetItem<'_>>,
) {
    if !shell.transition.is_visible() {
        return;
    }
    let alpha = shell.transition.eased_alpha();
    for (base, bg, border, text) in &mut fade_q {
        if let (Some(base_bg), Some(mut bg)) = (base.bg, bg) {
            bg.0 = base_bg.with_alpha(base_bg.alpha() * alpha);
        }
        if let (Some(base_border), Some(mut border)) = (base.border, border) {
            *border = BorderColor::all(base_border.with_alpha(base_border.alpha() * alpha));
        }
        if let (Some(base_text), Some(mut text)) = (base.text, text) {
            text.0 = base_text.with_alpha(base_text.alpha() * alpha);
        }
    }
}
