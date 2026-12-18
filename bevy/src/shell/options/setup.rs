//! Initial Bevy UI hierarchy construction and display-sync scheduling for Options.

use bevy::prelude::*;
use bevy::ui::RelativeCursorPosition;
use psiv_data::settings::PlayerSettings;
use psiv_shell::options_nav::close_button_label;

use super::{
    DEFAULT_VIEWPORT, OptionsActionsBar, OptionsCloseButton, OptionsCloseLabel,
    OptionsDescriptionBox, OptionsDescriptionText, OptionsFooter, OptionsHeaderBadge,
    OptionsHeaderDivider, OptionsOverlayRoot, OptionsPanel, OptionsResetTabButton, OptionsRowsList,
    OptionsRowsScroll, OptionsScaledText, OptionsState, OptionsStatusText, OptionsTabsBar,
    SHELL_OPTIONS_Z_INDEX, view,
};
use crate::session_host::HostUpdateSet;
use crate::shell::font::ShellFont;
use crate::shell::theme::{
    BORDER_GLASS, GLASS_SURFACE, OverlayBounds, SCRIM_MODAL, pause_drawer_scale, scaled_font,
};
use crate::shell::widgets::{
    ShellFadeColor, description_box_node, divider_node, menu_row_style, modal_panel_node,
    scrim_node, text_bundle,
};
use crate::shell::{TEXT_CYAN, TEXT_GOLD, TEXT_MUTED, TEXT_WHITE};

/// Spawns the `OptionsOverlayRoot` hierarchy under `ui_cam` and registers
/// the chained `Update` display-sync systems in [`HostUpdateSet::SyncDisplay`].
pub(in crate::shell) fn install_options_ui(
    app: &mut App,
    ui_cam: Entity,
    settings: &PlayerSettings,
    persistence_notice: Option<String>,
    persistence_is_error: bool,
    open_immediately: bool,
) {
    let font = app.world().resource::<ShellFont>().clone();
    let mut state = OptionsState::new(settings);
    if open_immediately {
        state.open(
            settings,
            persistence_notice,
            persistence_is_error,
            DEFAULT_VIEWPORT,
            true,
        );
    }
    let scale = pause_drawer_scale(DEFAULT_VIEWPORT, settings.graphics.ui_scale_pct);
    let bounds = OverlayBounds::for_viewport(DEFAULT_VIEWPORT, true);

    let world = app.world_mut();
    let root_id = world
        .spawn((
            OptionsOverlayRoot,
            UiTargetCamera(ui_cam),
            scrim_node(SCRIM_MODAL, SHELL_OPTIONS_Z_INDEX),
        ))
        .id();
    if let Some(mut node) = world.entity_mut(root_id).get_mut::<Node>() {
        node.display = if open_immediately {
            Display::Flex
        } else {
            Display::None
        };
    }

    let panel_id = world
        .spawn((OptionsPanel, modal_panel_node(bounds, scale)))
        .id();
    let mut header_id = Entity::PLACEHOLDER;
    let mut scroll_id = Entity::PLACEHOLDER;
    let mut desc_id = Entity::PLACEHOLDER;
    let mut actions_id = Entity::PLACEHOLDER;

    world.entity_mut(panel_id).with_children(|col| {
        header_id = col
            .spawn(Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                ..default()
            })
            .id();
        col.spawn((OptionsHeaderDivider, divider_node(scale)));
        col.spawn((
            OptionsTabsBar,
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                column_gap: Val::Px(6.0),
                ..default()
            },
        ));
        scroll_id = col
            .spawn((
                OptionsRowsScroll,
                Node {
                    width: Val::Percent(100.0),
                    flex_grow: 1.0,
                    flex_shrink: 1.0,
                    min_height: Val::Px(0.0),
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition(Vec2::ZERO),
            ))
            .id();
        desc_id = col
            .spawn((OptionsDescriptionBox, description_box_node(scale)))
            .id();
        col.spawn((
            OptionsStatusText,
            OptionsScaledText(12),
            Node {
                width: Val::Percent(100.0),
                display: Display::None,
                ..default()
            },
            text_bundle("", &font, scaled_font(12, scale), TEXT_MUTED),
        ));
        actions_id = col
            .spawn((
                OptionsActionsBar,
                Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Row,
                    column_gap: Val::Px((8.0 * scale).round()),
                    ..default()
                },
            ))
            .id();
        col.spawn((
            OptionsFooter,
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::top(Val::Px((4.0 * scale).round())),
                ..default()
            },
        ));
    });

    world.entity_mut(header_id).with_children(|row| {
        row.spawn((
            OptionsScaledText(20),
            text_bundle("OPTIONS", &font, scaled_font(20, scale), TEXT_GOLD),
        ));
        row.spawn((
            OptionsHeaderBadge,
            Node {
                padding: UiRect::axes(
                    Val::Px((8.0 * scale).round()),
                    Val::Px((3.0 * scale).round()),
                ),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(4.0)),
                ..default()
            },
            BackgroundColor(GLASS_SURFACE),
            BorderColor::all(BORDER_GLASS),
            ShellFadeColor::surface(GLASS_SURFACE, BORDER_GLASS),
        ))
        .with_child((
            OptionsScaledText(11),
            text_bundle("LIVE PREVIEW", &font, scaled_font(11, scale), TEXT_CYAN),
        ));
    });

    world.entity_mut(scroll_id).with_children(|scroll| {
        scroll.spawn((
            OptionsRowsList,
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px((6.0 * scale).round()),
                ..default()
            },
        ));
    });

    world.entity_mut(desc_id).with_child((
        OptionsDescriptionText,
        OptionsScaledText(12),
        text_bundle(
            "Select a setting to customize.",
            &font,
            scaled_font(12, scale),
            TEXT_WHITE,
        ),
    ));

    world.entity_mut(actions_id).with_children(|bar| {
        let mut reset_node = menu_row_style(false, scale);
        reset_node.0.width = Val::Auto;
        bar.spawn((
            OptionsResetTabButton,
            RelativeCursorPosition::default(),
            reset_node.0,
            reset_node.1,
            reset_node.2,
            ShellFadeColor::surface(reset_node.1.0, reset_node.2.top),
        ))
        .with_child((
            OptionsScaledText(13),
            text_bundle("Reset Tab", &font, scaled_font(13, scale), TEXT_WHITE),
        ));

        let mut close_node = menu_row_style(false, scale);
        close_node.0.width = Val::Auto;
        close_node.0.flex_grow = 1.0;
        bar.spawn((
            OptionsCloseButton,
            RelativeCursorPosition::default(),
            close_node.0,
            close_node.1,
            close_node.2,
            ShellFadeColor::surface(close_node.1.0, close_node.2.top),
        ))
        .with_child((
            OptionsCloseLabel,
            OptionsScaledText(13),
            text_bundle(
                close_button_label(settings.input.controller_glyphs),
                &font,
                scaled_font(13, scale),
                TEXT_WHITE,
            ),
        ));
    });

    world.entity_mut(root_id).add_child(panel_id);
    app.insert_resource(state);
    app.add_systems(
        Update,
        (
            view::sync_options_chrome_system,
            view::sync_options_chrome_scale_system,
            view::sync_options_values_system,
            view::sync_options_fade_system,
        )
            .chain()
            .in_set(HostUpdateSet::SyncDisplay),
    );
}
