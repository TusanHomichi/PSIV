//! Initial Bevy UI hierarchy construction and display-sync scheduling for
//! the Title mod HUD badge, save-profile banner, and Installed Mods modal.

use bevy::prelude::*;
use bevy::ui::RelativeCursorPosition;
use psiv_data::settings::PlayerSettings;
use psiv_shell::mod_ui::ModTitleState;

use super::{
    DEFAULT_VIEWPORT, ModsActionsBar, ModsCloseButton, ModsCloseLabel, ModsFooter,
    ModsHeaderDivider, ModsHudBanner, ModsHudBannerLabel, ModsHudBar, ModsHudButton,
    ModsHudButtonLabel, ModsHudRoot, ModsNoticeCard, ModsNoticeContainer, ModsNoticeDetail,
    ModsNoticeDismissButton, ModsNoticeDismissLabel, ModsNoticeTitle, ModsOverlayRoot, ModsPanel,
    ModsProblemText, ModsReadOnlyText, ModsReloadButton, ModsRescanButton, ModsRowsList,
    ModsRowsScroll, ModsSaveProfileText, ModsScaledText, ModsSourceSummaryText, ModsState,
    ModsStatusText, ModsSuggestButton, SHELL_MODS_HUD_Z_INDEX, SHELL_MODS_Z_INDEX,
    mods_modal_scale, view,
};
use crate::session_host::HostUpdateSet;
use crate::shell::font::ShellFont;
use crate::shell::theme::{
    BORDER_FOCUS, BORDER_GLASS, GLASS_SURFACE, OverlayBounds, SCRIM_MODAL, scaled_border_width,
    scaled_font, scaled_radius,
};
use crate::shell::widgets::{
    ShellFadeColor, divider_node, menu_row_style, modal_panel_node, scrim_node, text_bundle,
};
use crate::shell::{TEXT_BODY, TEXT_CYAN, TEXT_ERROR, TEXT_GOLD, TEXT_MUTED, TEXT_WHITE};

fn spawn_action_button<M: Component>(
    parent: &mut ChildSpawner,
    marker: M,
    primary: bool,
    visible: bool,
    label: &str,
    font: &ShellFont,
    scale: f32,
) {
    let (mut node, bg, border, fg) = menu_row_style(primary, scale);
    node.width = Val::Auto;
    node.display = if visible {
        Display::Flex
    } else {
        Display::None
    };
    node.padding = UiRect::axes(
        Val::Px((12.0 * scale).round()),
        Val::Px((7.0 * scale).round()),
    );
    parent
        .spawn((
            marker,
            RelativeCursorPosition::default(),
            node,
            bg,
            border,
            ShellFadeColor::surface(bg.0, border.top),
        ))
        .with_child((
            ModsScaledText(13),
            text_bundle(label, font, scaled_font(13, scale), fg),
        ));
}

fn spawn_mods_hud(world: &mut World, ui_cam: Entity, font: &ShellFont, scale: f32) {
    let bw = scaled_border_width(1, scale);
    let r6 = scaled_radius(6.0, scale);
    let hud_margin = (12.0 * scale).round().clamp(8.0, 32.0);
    let mx = (24.0 * scale).round().clamp(12.0, 48.0);
    let my = (12.0 * scale).round().clamp(8.0, 28.0);

    let hud_root = world
        .spawn((
            ModsHudRoot,
            UiTargetCamera(ui_cam),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::SpaceBetween,
                ..default()
            },
            GlobalZIndex(SHELL_MODS_HUD_Z_INDEX),
        ))
        .id();

    world.entity_mut(hud_root).with_children(|root| {
        root.spawn((
            ModsHudBar,
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::new(
                    Val::Px(hud_margin),
                    Val::Px(hud_margin),
                    Val::Px(hud_margin),
                    Val::Px(0.0),
                ),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px((10.0 * scale).round()),
                display: Display::None,
                ..default()
            },
        ))
        .with_children(|bar| {
            bar.spawn((
                ModsHudButton,
                RelativeCursorPosition::default(),
                Node {
                    padding: UiRect::axes(
                        Val::Px((10.0 * scale).round()),
                        Val::Px((5.0 * scale).round()),
                    ),
                    border: UiRect::all(Val::Px(bw)),
                    border_radius: BorderRadius::all(Val::Px(r6)),
                    display: Display::None,
                    ..default()
                },
                BackgroundColor(GLASS_SURFACE),
                BorderColor::all(BORDER_GLASS),
            ))
            .with_child((
                ModsHudButtonLabel,
                text_bundle("Mods [M]", font, scaled_font(13, scale), TEXT_WHITE),
            ));

            bar.spawn((
                ModsHudBanner,
                Node {
                    padding: UiRect::axes(
                        Val::Px((12.0 * scale).round()),
                        Val::Px((6.0 * scale).round()),
                    ),
                    border: UiRect::all(Val::Px(bw)),
                    border_radius: BorderRadius::all(Val::Px(r6)),
                    display: Display::None,
                    ..default()
                },
                BackgroundColor(GLASS_SURFACE),
                BorderColor::all(BORDER_GLASS),
            ))
            .with_child((
                ModsHudBannerLabel,
                text_bundle("", font, scaled_font(14, scale), TEXT_GOLD),
            ));
        });

        root.spawn((
            ModsNoticeContainer,
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::axes(Val::Px(mx), Val::Px(my)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                display: Display::None,
                ..default()
            },
        ))
        .with_child((
            ModsNoticeCard,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px((14.0 * scale).round()),
                padding: UiRect::axes(
                    Val::Px((16.0 * scale).round()),
                    Val::Px((8.0 * scale).round()),
                ),
                border: UiRect::all(Val::Px(bw)),
                border_radius: BorderRadius::all(Val::Px(r6)),
                max_width: Val::Px(640.0),
                ..default()
            },
            BackgroundColor(GLASS_SURFACE),
            BorderColor::all(BORDER_FOCUS),
        ))
        .with_children(|card| {
            card.spawn(Node {
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px((3.0 * scale).round().max(1.0)),
                flex_shrink: 1.0,
                ..default()
            })
            .with_children(|col| {
                col.spawn((
                    ModsNoticeTitle,
                    text_bundle("", font, scaled_font(15, scale), TEXT_GOLD),
                ));
                col.spawn((
                    ModsNoticeDetail,
                    text_bundle("", font, scaled_font(13, scale), TEXT_BODY),
                ));
            });
            card.spawn((
                ModsNoticeDismissButton,
                RelativeCursorPosition::default(),
                Node {
                    padding: UiRect::axes(
                        Val::Px((10.0 * scale).round()),
                        Val::Px((5.0 * scale).round()),
                    ),
                    border: UiRect::all(Val::Px(bw)),
                    border_radius: BorderRadius::all(Val::Px(r6)),
                    ..default()
                },
                BackgroundColor(GLASS_SURFACE),
                BorderColor::all(BORDER_GLASS),
            ))
            .with_child((
                ModsNoticeDismissLabel,
                text_bundle("OK", font, scaled_font(13, scale), TEXT_WHITE),
            ));
        });
    });
}

fn spawn_mods_modal(
    world: &mut World,
    ui_cam: Entity,
    font: &ShellFont,
    scale: f32,
    open_immediately: bool,
) {
    let bounds = OverlayBounds::for_viewport(DEFAULT_VIEWPORT, false);
    let root_id = world
        .spawn((
            ModsOverlayRoot,
            UiTargetCamera(ui_cam),
            scrim_node(SCRIM_MODAL, SHELL_MODS_Z_INDEX),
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
        .spawn((ModsPanel, modal_panel_node(bounds, scale)))
        .id();
    let mut scroll_id = Entity::PLACEHOLDER;
    let mut actions_id = Entity::PLACEHOLDER;

    world.entity_mut(panel_id).with_children(|col| {
        col.spawn((
            ModsScaledText(21),
            text_bundle("INSTALLED MODS", font, scaled_font(21, scale), TEXT_GOLD),
        ));
        col.spawn((ModsHeaderDivider, divider_node(scale)));
        col.spawn((
            ModsSourceSummaryText,
            ModsScaledText(13),
            text_bundle("", font, scaled_font(13, scale), TEXT_CYAN),
        ));
        col.spawn((
            ModsSaveProfileText,
            ModsScaledText(12),
            text_bundle("", font, scaled_font(12, scale), TEXT_GOLD),
        ));
        col.spawn((
            ModsProblemText,
            ModsScaledText(13),
            Node {
                display: Display::None,
                ..default()
            },
            text_bundle("", font, scaled_font(13, scale), TEXT_ERROR),
        ));
        col.spawn((
            ModsReadOnlyText,
            ModsScaledText(13),
            Node {
                display: Display::None,
                ..default()
            },
            text_bundle("", font, scaled_font(13, scale), TEXT_MUTED),
        ));

        scroll_id = col
            .spawn((
                ModsRowsScroll,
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

        col.spawn((
            ModsStatusText,
            ModsScaledText(13),
            Node {
                width: Val::Percent(100.0),
                display: Display::None,
                ..default()
            },
            text_bundle("", font, scaled_font(13, scale), TEXT_CYAN),
        ));

        actions_id = col
            .spawn((
                ModsActionsBar,
                Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: Val::Px((10.0 * scale).round()),
                    row_gap: Val::Px((6.0 * scale).round()),
                    ..default()
                },
            ))
            .id();

        col.spawn((
            ModsFooter,
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::top(Val::Px((4.0 * scale).round())),
                ..default()
            },
        ));
    });

    world.entity_mut(scroll_id).with_children(|scroll| {
        scroll.spawn((
            ModsRowsList,
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px((8.0 * scale).round()),
                ..default()
            },
        ));
    });

    world.entity_mut(actions_id).with_children(|bar| {
        spawn_action_button(bar, ModsRescanButton, false, false, "Rescan", font, scale);
        spawn_action_button(
            bar,
            ModsSuggestButton,
            false,
            false,
            "Apply Suggested Order",
            font,
            scale,
        );
        spawn_action_button(
            bar,
            ModsReloadButton,
            true,
            false,
            "Apply & Reload",
            font,
            scale,
        );
        let (mut close_node, close_bg, close_border, close_fg) = menu_row_style(true, scale);
        close_node.width = Val::Auto;
        close_node.flex_grow = 1.0;
        close_node.padding = UiRect::axes(
            Val::Px((12.0 * scale).round()),
            Val::Px((7.0 * scale).round()),
        );
        bar.spawn((
            ModsCloseButton,
            RelativeCursorPosition::default(),
            close_node,
            close_bg,
            close_border,
            ShellFadeColor::surface(close_bg.0, close_border.top),
        ))
        .with_child((
            ModsCloseLabel,
            ModsScaledText(13),
            text_bundle("Close", font, scaled_font(13, scale), close_fg),
        ));
    });

    world.entity_mut(root_id).add_child(panel_id);
}

/// Spawns `ModsHudRoot` and `ModsOverlayRoot` under `ui_cam` and registers
/// the chained `Update` display-sync systems in [`HostUpdateSet::SyncDisplay`].
pub(in crate::shell) fn install_mods_ui(
    app: &mut App,
    ui_cam: Entity,
    settings: &PlayerSettings,
    title_state: ModTitleState,
    open_immediately: bool,
) {
    let font = app.world().resource::<ShellFont>().clone();
    let mut state = ModsState::new(settings, title_state);
    if open_immediately {
        state.open(
            DEFAULT_VIEWPORT,
            settings.graphics.ui_scale_pct,
            settings.input.controller_glyphs,
            true,
        );
    }
    let scale = mods_modal_scale(DEFAULT_VIEWPORT, settings.graphics.ui_scale_pct);
    let world = app.world_mut();
    spawn_mods_hud(world, ui_cam, &font, scale);
    spawn_mods_modal(world, ui_cam, &font, scale, open_immediately);

    app.insert_resource(state);
    app.add_systems(
        Update,
        (
            view::sync_mods_hud_system,
            view::sync_mods_chrome_system,
            view::sync_mods_chrome_scale_system,
            view::sync_mods_rows_system,
            view::sync_mods_fade_system,
        )
            .chain()
            .in_set(HostUpdateSet::SyncDisplay),
    );
}
