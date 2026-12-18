//! Dynamic Bevy UI rebuilding, Title mod HUD synchronization, in-place focus
//! updates, scrolling, chrome scaling, and subtree fading for `ModsOverlay`.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui::RelativeCursorPosition;
use bevy::window::PrimaryWindow;
use psiv_shell::mod_ui::{
    MAX_ROW_PROBLEMS, ModListRow, ModRowStatus, format_active_mods_banner,
    format_mods_button_label, format_row_title, format_save_profile_notice,
};

use super::{
    DEFAULT_VIEWPORT, ModsActionsBar, ModsCloseButton, ModsFooter, ModsHeaderDivider,
    ModsHudBanner, ModsHudBannerLabel, ModsHudBar, ModsHudButton, ModsHudButtonLabel, ModsHudRoot,
    ModsNoticeCard, ModsNoticeContainer, ModsNoticeDetail, ModsNoticeDismissButton,
    ModsNoticeDismissLabel, ModsNoticeTitle, ModsOverlayRoot, ModsPanel, ModsProblemText,
    ModsReadOnlyText, ModsReloadButton, ModsRescanButton, ModsRowCard, ModsRowMoveButton,
    ModsRowToggleButton, ModsRowsList, ModsRowsScroll, ModsSaveProfileText, ModsScaledText,
    ModsSourceSummaryText, ModsState, ModsStatusText, ModsSuggestButton, mods_modal_scale,
};
use crate::session_host::PsivSessionResource;
use crate::shell::font::ShellFont;
use crate::shell::nav::PromptAction;
use crate::shell::options::StatusTone;
use crate::shell::pause_drawer::ShellState;
use crate::shell::theme::{
    BORDER_GLASS, GLASS_PANEL_BG, GLASS_SURFACE_DEEP, OverlayBounds, SCRIM_MODAL, TEXT_CYAN,
    TEXT_ERROR, TEXT_GOLD, TEXT_GREEN, TEXT_MUTED, TEXT_WHITE, scaled_border_width, scaled_font,
    scaled_radius,
};
use crate::shell::widgets::{
    FadeTargetItem, ShellFadeColor, apply_subtree_fade, despawn_children, menu_row_style,
    spawn_prompt_footer, text_bundle,
};

type HudBarFilter = (With<ModsHudBar>, Without<ModsHudRoot>);
type HudBtnFilter = (
    With<ModsHudButton>,
    Without<ModsHudRoot>,
    Without<ModsHudBar>,
);
type HudBannerFilter = (
    With<ModsHudBanner>,
    Without<ModsHudRoot>,
    Without<ModsHudBar>,
    Without<ModsHudButton>,
);
type HudNoticeFilter = (
    With<ModsNoticeContainer>,
    Without<ModsHudRoot>,
    Without<ModsHudBar>,
    Without<ModsHudButton>,
    Without<ModsHudBanner>,
);
type HudNoticeCardFilter = (
    With<ModsNoticeCard>,
    Without<ModsHudRoot>,
    Without<ModsHudBar>,
    Without<ModsHudButton>,
    Without<ModsHudBanner>,
    Without<ModsNoticeContainer>,
);
type HudNoticeDismissFilter = (
    With<ModsNoticeDismissButton>,
    Without<ModsHudRoot>,
    Without<ModsHudBar>,
    Without<ModsHudButton>,
    Without<ModsHudBanner>,
    Without<ModsNoticeContainer>,
    Without<ModsNoticeCard>,
);
type HudBannerLabelFilter = (With<ModsHudBannerLabel>, Without<ModsHudButtonLabel>);
type HudNoticeTitleFilter = (
    With<ModsNoticeTitle>,
    Without<ModsHudButtonLabel>,
    Without<ModsHudBannerLabel>,
);
type HudNoticeDetailFilter = (
    With<ModsNoticeDetail>,
    Without<ModsHudButtonLabel>,
    Without<ModsHudBannerLabel>,
    Without<ModsNoticeTitle>,
);
type HudNoticeDismissLabelFilter = (
    With<ModsNoticeDismissLabel>,
    Without<ModsHudButtonLabel>,
    Without<ModsHudBannerLabel>,
    Without<ModsNoticeTitle>,
    Without<ModsNoticeDetail>,
);

#[derive(SystemParam)]
pub(super) struct ModsHudUi<'w, 's> {
    hud_root_q: Query<'w, 's, &'static mut Node, With<ModsHudRoot>>,
    hud_bar_q: Query<'w, 's, &'static mut Node, HudBarFilter>,
    hud_btn_q: Query<'w, 's, &'static mut Node, HudBtnFilter>,
    hud_btn_label_q:
        Query<'w, 's, (&'static mut Text, &'static mut TextFont), With<ModsHudButtonLabel>>,
    banner_q: Query<'w, 's, &'static mut Node, HudBannerFilter>,
    banner_label_q: Query<'w, 's, (&'static mut Text, &'static mut TextFont), HudBannerLabelFilter>,
    notice_q: Query<'w, 's, &'static mut Node, HudNoticeFilter>,
    notice_card_q: Query<'w, 's, &'static mut Node, HudNoticeCardFilter>,
    notice_title_q: Query<'w, 's, (&'static mut Text, &'static mut TextFont), HudNoticeTitleFilter>,
    notice_detail_q:
        Query<'w, 's, (&'static mut Text, &'static mut TextFont), HudNoticeDetailFilter>,
    notice_dismiss_q: Query<'w, 's, &'static mut Node, HudNoticeDismissFilter>,
    notice_dismiss_label_q: Query<'w, 's, &'static mut TextFont, HudNoticeDismissLabelFilter>,
}

type PanelFilter = (With<ModsPanel>, Without<ModsOverlayRoot>);
type SaveProfileFilter = (With<ModsSaveProfileText>, Without<ModsSourceSummaryText>);
type ProblemFilter = (
    With<ModsProblemText>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsSourceSummaryText>,
    Without<ModsSaveProfileText>,
);
type ReadOnlyFilter = (
    With<ModsReadOnlyText>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsSourceSummaryText>,
    Without<ModsSaveProfileText>,
    Without<ModsProblemText>,
);
type ListFilter = (
    With<ModsRowsList>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsProblemText>,
    Without<ModsReadOnlyText>,
);
type StatusFilter = (
    With<ModsStatusText>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsSourceSummaryText>,
    Without<ModsSaveProfileText>,
    Without<ModsProblemText>,
    Without<ModsReadOnlyText>,
    Without<ModsRowsList>,
);
type RescanFilter = (
    With<ModsRescanButton>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsProblemText>,
    Without<ModsReadOnlyText>,
    Without<ModsRowsList>,
    Without<ModsStatusText>,
);
type SuggestFilter = (
    With<ModsSuggestButton>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsProblemText>,
    Without<ModsReadOnlyText>,
    Without<ModsRowsList>,
    Without<ModsStatusText>,
    Without<ModsRescanButton>,
);
type ReloadFilter = (
    With<ModsReloadButton>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsProblemText>,
    Without<ModsReadOnlyText>,
    Without<ModsRowsList>,
    Without<ModsStatusText>,
    Without<ModsRescanButton>,
    Without<ModsSuggestButton>,
);
type FooterFilter = (
    With<ModsFooter>,
    Without<ModsOverlayRoot>,
    Without<ModsPanel>,
    Without<ModsProblemText>,
    Without<ModsReadOnlyText>,
    Without<ModsRowsList>,
    Without<ModsStatusText>,
    Without<ModsRescanButton>,
    Without<ModsSuggestButton>,
    Without<ModsReloadButton>,
);

#[derive(SystemParam)]
pub(super) struct ModsChromeUi<'w, 's> {
    root_q: Query<'w, 's, (&'static mut Node, &'static mut BackgroundColor), With<ModsOverlayRoot>>,
    panel_q: Query<'w, 's, (&'static mut Node, &'static mut ShellFadeColor), PanelFilter>,
    summary_q: Query<'w, 's, &'static mut Text, With<ModsSourceSummaryText>>,
    save_profile_q: Query<'w, 's, &'static mut Text, SaveProfileFilter>,
    problem_q: Query<'w, 's, (&'static mut Node, &'static mut Text), ProblemFilter>,
    read_only_q: Query<'w, 's, (&'static mut Node, &'static mut Text), ReadOnlyFilter>,
    list_q: Query<'w, 's, (Entity, &'static mut Node, Option<&'static Children>), ListFilter>,
    status_q: Query<
        'w,
        's,
        (
            &'static mut Node,
            &'static mut Text,
            &'static mut ShellFadeColor,
        ),
        StatusFilter,
    >,
    rescan_q: Query<'w, 's, &'static mut Node, RescanFilter>,
    suggest_q: Query<'w, 's, &'static mut Node, SuggestFilter>,
    reload_q: Query<'w, 's, &'static mut Node, ReloadFilter>,
    footer_q: Query<'w, 's, (Entity, &'static mut Node, Option<&'static Children>), FooterFilter>,
}

type ActionsBarScaleFilter = (With<ModsActionsBar>, Without<ModsHeaderDivider>);
type ActionButtonsScaleFilter = (
    Or<(
        With<ModsRescanButton>,
        With<ModsSuggestButton>,
        With<ModsReloadButton>,
        With<ModsCloseButton>,
    )>,
    Without<ModsHeaderDivider>,
    Without<ModsActionsBar>,
);

#[derive(SystemParam)]
pub(super) struct ModsChromeScaleUi<'w, 's> {
    scaled_text_q: Query<'w, 's, (&'static ModsScaledText, &'static mut TextFont)>,
    divider_q: Query<'w, 's, &'static mut Node, With<ModsHeaderDivider>>,
    actions_bar_q: Query<'w, 's, &'static mut Node, ActionsBarScaleFilter>,
    action_btns_q: Query<
        'w,
        's,
        (
            &'static mut Node,
            Option<&'static ModsReloadButton>,
            Option<&'static ModsCloseButton>,
        ),
        ActionButtonsScaleFilter,
    >,
}

type RowsScrollFilter = (With<ModsRowsScroll>, Without<ModsRowCard>);

#[derive(SystemParam)]
pub(super) struct ModsRowsUi<'w, 's> {
    row_cards_q: Query<
        'w,
        's,
        (
            &'static ModsRowCard,
            &'static mut Node,
            &'static mut ShellFadeColor,
        ),
    >,
    scroll_q: Query<'w, 's, (&'static mut ScrollPosition, &'static ComputedNode), RowsScrollFilter>,
}

fn spawn_row_control_btn<M: Component>(
    parent: &mut ChildSpawnerCommands,
    marker: M,
    label: &str,
    font: &ShellFont,
    scale: f32,
) {
    let bw = scaled_border_width(1, scale);
    let rad = scaled_radius(5.0, scale);
    parent
        .spawn((
            marker,
            RelativeCursorPosition::default(),
            Node {
                padding: UiRect::axes(
                    Val::Px((8.0 * scale).round()),
                    Val::Px((3.0 * scale).round()),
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

fn status_badge_color(status: ModRowStatus) -> Color {
    match status {
        ModRowStatus::Active => TEXT_GREEN,
        ModRowStatus::EnabledPendingReload => TEXT_CYAN,
        ModRowStatus::ReorderedPendingReload | ModRowStatus::Waiting | ModRowStatus::Bypassed => {
            TEXT_GOLD
        }
        ModRowStatus::Disabled | ModRowStatus::DisabledPendingReload => TEXT_MUTED,
        ModRowStatus::Invalid | ModRowStatus::Duplicate | ModRowStatus::Misplaced => TEXT_ERROR,
    }
}

fn spawn_mod_row_card(
    parent: &mut ChildSpawnerCommands,
    row_idx: usize,
    row: &ModListRow,
    selected: bool,
    font: &ShellFont,
    scale: f32,
) {
    let (mut card_node, card_bg, card_border, _) = menu_row_style(selected, scale);
    card_node.flex_direction = FlexDirection::Row;
    card_node.justify_content = JustifyContent::SpaceBetween;
    card_node.align_items = AlignItems::Center;
    card_node.column_gap = Val::Px((10.0 * scale).round());
    card_node.padding = UiRect::axes(
        Val::Px((12.0 * scale).round()),
        Val::Px((8.0 * scale).round()),
    );

    parent
        .spawn((
            ModsRowCard(row_idx),
            RelativeCursorPosition::default(),
            card_node,
            card_bg,
            card_border,
            ShellFadeColor::surface(card_bg.0, card_border.top),
        ))
        .with_children(|card| {
            card.spawn(Node {
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                flex_shrink: 1.0,
                row_gap: Val::Px((2.0 * scale).round().max(1.0)),
                ..default()
            })
            .with_children(|info| {
                let title_col = if row.total_conversion {
                    TEXT_GOLD
                } else {
                    TEXT_WHITE
                };
                info.spawn(text_bundle(
                    format_row_title(row),
                    font,
                    scaled_font(15, scale),
                    title_col,
                ));
                if !row.requires.is_empty() {
                    info.spawn(text_bundle(
                        format!("Requires: {}", row.requires.join(", ")),
                        font,
                        scaled_font(12, scale),
                        TEXT_CYAN,
                    ));
                }
                if let Some(desc) = &row.description {
                    let desc_col = if matches!(
                        row.status,
                        ModRowStatus::Invalid | ModRowStatus::Duplicate | ModRowStatus::Misplaced
                    ) {
                        TEXT_ERROR
                    } else {
                        TEXT_MUTED
                    };
                    info.spawn(text_bundle(desc, font, scaled_font(13, scale), desc_col));
                }
                for problem in row.problems.iter().take(MAX_ROW_PROBLEMS) {
                    info.spawn(text_bundle(
                        problem,
                        font,
                        scaled_font(12, scale),
                        TEXT_ERROR,
                    ));
                }
                if row.problems.len() > MAX_ROW_PROBLEMS {
                    let extra = row.problems.len() - MAX_ROW_PROBLEMS;
                    info.spawn(text_bundle(
                        format!("(+{extra} more problem(s))"),
                        font,
                        scaled_font(12, scale),
                        TEXT_ERROR,
                    ));
                }
            });

            card.spawn(Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px((6.0 * scale).round()),
                ..default()
            })
            .with_children(|ctl| {
                ctl.spawn(text_bundle(
                    row.status.badge_text(),
                    font,
                    scaled_font(13, scale),
                    status_badge_color(row.status),
                ));
                if row.can_move_up {
                    spawn_row_control_btn(
                        ctl,
                        ModsRowMoveButton {
                            row: row_idx,
                            delta: -1,
                        },
                        "Up",
                        font,
                        scale,
                    );
                }
                if row.can_move_down {
                    spawn_row_control_btn(
                        ctl,
                        ModsRowMoveButton {
                            row: row_idx,
                            delta: 1,
                        },
                        "Dn",
                        font,
                        scale,
                    );
                }
                if let Some(next) = row.toggle {
                    spawn_row_control_btn(
                        ctl,
                        ModsRowToggleButton {
                            row: row_idx,
                            target_enabled: next,
                        },
                        if next { "Enable" } else { "Disable" },
                        font,
                        scale,
                    );
                }
            });
        });
}

pub(super) fn sync_mods_hud_system(
    windows: Query<&Window, With<PrimaryWindow>>,
    session: Option<Res<PsivSessionResource>>,
    shell: Res<ShellState>,
    mut mods: ResMut<ModsState>,
    mut ui: ModsHudUi<'_, '_>,
) {
    mods.sync_from_settings(shell.settings());

    let viewport = windows
        .single()
        .map_or(DEFAULT_VIEWPORT, |w| w.resolution.size());
    if (viewport - mods.last_viewport).length_squared() > 0.5 {
        mods.last_viewport = viewport;
        mods.dirty_hud = true;
        mods.dirty_layout = true;
    }

    let title_phase = session
        .as_deref()
        .and_then(|s| s.session().title())
        .map(|t| t.phase);
    let overlay_open = shell.nav().any_open();
    if mods.last_title_phase != title_phase || mods.last_hud_active != !overlay_open {
        mods.last_title_phase = title_phase;
        mods.last_hud_active = !overlay_open;
        mods.dirty_hud = true;
    }

    if !mods.dirty_hud {
        return;
    }
    mods.dirty_hud = false;

    let vis = mods.hud_visibility(title_phase);
    let hud_visible = !overlay_open
        && (vis.show_active_mods_banner || vis.show_mods_button || vis.show_save_notice);

    for mut node in &mut ui.hud_root_q {
        node.display = if hud_visible {
            Display::Flex
        } else {
            Display::None
        };
    }
    if !hud_visible {
        return;
    }

    let scale = mods_modal_scale(viewport, shell.settings().graphics.ui_scale_pct);
    let bw = scaled_border_width(1, scale);
    let r6 = scaled_radius(6.0, scale);
    let hud_margin = (12.0 * scale).round().clamp(8.0, 32.0);
    let mx = (24.0 * scale).round().clamp(12.0, 48.0);
    let my = (12.0 * scale).round().clamp(8.0, 28.0);
    let notice_max_w = (viewport.x * 0.68).round().clamp(240.0, 1280.0);

    for mut node in &mut ui.hud_bar_q {
        node.display = if vis.show_active_mods_banner || vis.show_mods_button {
            Display::Flex
        } else {
            Display::None
        };
        node.padding = UiRect::new(
            Val::Px(hud_margin),
            Val::Px(hud_margin),
            Val::Px(hud_margin),
            Val::Px(0.0),
        );
        node.column_gap = Val::Px((10.0 * scale).round());
    }

    for mut node in &mut ui.hud_btn_q {
        node.display = if vis.show_mods_button {
            Display::Flex
        } else {
            Display::None
        };
        node.padding = UiRect::axes(
            Val::Px((10.0 * scale).round()),
            Val::Px((5.0 * scale).round()),
        );
        node.border = UiRect::all(Val::Px(bw));
        node.border_radius = BorderRadius::all(Val::Px(r6));
    }
    let btn_label = format_mods_button_label(
        &mods.title_state().active,
        mods.title_state().discovered_count,
        &mods.title_state().source,
    );
    for (mut text, mut font) in &mut ui.hud_btn_label_q {
        text.0 = btn_label.clone();
        font.font_size = FontSize::Px(scaled_font(13, scale));
    }

    for mut node in &mut ui.banner_q {
        node.display = if vis.show_active_mods_banner {
            Display::Flex
        } else {
            Display::None
        };
        node.padding = UiRect::axes(
            Val::Px((12.0 * scale).round()),
            Val::Px((6.0 * scale).round()),
        );
        node.border = UiRect::all(Val::Px(bw));
        node.border_radius = BorderRadius::all(Val::Px(r6));
    }
    let banner_text = format_active_mods_banner(&mods.title_state().active).unwrap_or_default();
    for (mut text, mut font) in &mut ui.banner_label_q {
        text.0 = banner_text.clone();
        font.font_size = FontSize::Px(scaled_font(14, scale));
    }

    for mut node in &mut ui.notice_q {
        node.display = if vis.show_save_notice {
            Display::Flex
        } else {
            Display::None
        };
        node.padding = UiRect::axes(Val::Px(mx), Val::Px(my));
    }
    for mut node in &mut ui.notice_card_q {
        node.max_width = Val::Px(notice_max_w);
        node.column_gap = Val::Px((14.0 * scale).round());
        node.padding = UiRect::axes(
            Val::Px((16.0 * scale).round()),
            Val::Px((8.0 * scale).round()),
        );
        node.border = UiRect::all(Val::Px(bw));
        node.border_radius = BorderRadius::all(Val::Px(r6));
    }
    for mut node in &mut ui.notice_dismiss_q {
        node.padding = UiRect::axes(
            Val::Px((10.0 * scale).round()),
            Val::Px((5.0 * scale).round()),
        );
        node.border = UiRect::all(Val::Px(bw));
        node.border_radius = BorderRadius::all(Val::Px(r6));
    }
    for mut font in &mut ui.notice_dismiss_label_q {
        font.font_size = FontSize::Px(scaled_font(13, scale));
    }

    let notice_view = mods
        .title_state()
        .save_notice
        .as_ref()
        .and_then(format_save_profile_notice);
    let (notice_title, notice_detail) = notice_view.map_or_else(
        || (String::new(), String::new()),
        |view| (view.title, view.details.join("  ·  ")),
    );
    for (mut text, mut font) in &mut ui.notice_title_q {
        text.0 = notice_title.clone();
        font.font_size = FontSize::Px(scaled_font(15, scale));
    }
    for (mut text, mut font) in &mut ui.notice_detail_q {
        text.0 = notice_detail.clone();
        font.font_size = FontSize::Px(scaled_font(13, scale));
    }
}

pub(super) fn sync_mods_chrome_system(
    mut commands: Commands,
    time: Res<Time>,
    font: Res<ShellFont>,
    shell: Res<ShellState>,
    mut mods: ResMut<ModsState>,
    mut ui: ModsChromeUi<'_, '_>,
) {
    mods.transition.tick(time.delta_secs());
    let visible = mods.is_visible();
    let alpha = mods.transition.eased_alpha();

    for (mut root_node, mut root_bg) in &mut ui.root_q {
        root_node.display = if visible {
            Display::Flex
        } else {
            Display::None
        };
        root_bg.0 = SCRIM_MODAL.with_alpha(SCRIM_MODAL.alpha() * alpha);
    }

    if !visible {
        return;
    }

    let viewport = mods.last_viewport;
    let settings = shell.settings();
    let scale = mods_modal_scale(viewport, settings.graphics.ui_scale_pct);
    let rect = OverlayBounds::for_viewport(viewport, false).panel_rect;
    let slide = mods.transition.slide_offset_px();
    let bw = scaled_border_width(1, scale);
    let rad = scaled_radius(10.0, scale);

    for (mut pnode, mut pfade) in &mut ui.panel_q {
        pnode.left = Val::Px(rect.x);
        pnode.top = Val::Px(rect.y + slide);
        pnode.width = Val::Px(rect.width);
        pnode.height = Val::Px(rect.height);
        pnode.row_gap = Val::Px((10.0 * scale).round());
        pnode.padding = UiRect::axes(
            Val::Px((22.0 * scale).round()),
            Val::Px((18.0 * scale).round()),
        );
        pnode.border = UiRect::all(Val::Px(bw));
        pnode.border_radius = BorderRadius::all(Val::Px(rad));
        *pfade = ShellFadeColor::surface(GLASS_PANEL_BG, BORDER_GLASS);
    }

    mods.layout_rebuilt_this_frame = mods.dirty_layout;
    if mods.dirty_layout {
        let selected_idx = mods.selected_index();
        if let Some(view) = mods.cached_view().cloned() {
            for mut text in &mut ui.summary_q {
                text.0 = view.source_summary.clone();
            }
            for mut text in &mut ui.save_profile_q {
                text.0 = view.save_profile_label.clone();
            }
            for (mut node, mut text) in &mut ui.problem_q {
                if let Some(problem) = &view.problem {
                    node.display = Display::Flex;
                    text.0 = problem.clone();
                } else {
                    node.display = Display::None;
                }
            }
            for (mut node, mut text) in &mut ui.read_only_q {
                if let Some(note) = &view.read_only_note {
                    node.display = Display::Flex;
                    text.0 = note.clone();
                } else {
                    node.display = Display::None;
                }
            }
            for mut node in &mut ui.rescan_q {
                node.display = if view.can_rescan {
                    Display::Flex
                } else {
                    Display::None
                };
            }
            for mut node in &mut ui.suggest_q {
                node.display = if view.can_suggest {
                    Display::Flex
                } else {
                    Display::None
                };
            }
            for mut node in &mut ui.reload_q {
                node.display = if view.can_reload {
                    Display::Flex
                } else {
                    Display::None
                };
            }

            if let Ok((list_entity, mut list_node, list_children)) = ui.list_q.single_mut() {
                list_node.row_gap = Val::Px((8.0 * scale).round());
                despawn_children(&mut commands, list_children);
                commands.entity(list_entity).with_children(|list| {
                    if view.rows.is_empty() {
                        list.spawn(text_bundle(
                            "No mods found in this folder.",
                            &font,
                            scaled_font(15, scale),
                            TEXT_MUTED,
                        ));
                    } else {
                        for (idx, row) in view.rows.iter().enumerate() {
                            spawn_mod_row_card(
                                list,
                                idx,
                                row,
                                selected_idx == Some(idx),
                                &font,
                                scale,
                            );
                        }
                    }
                });
            }
        }

        if let Ok((footer_entity, mut footer_node, footer_children)) = ui.footer_q.single_mut() {
            footer_node.padding = UiRect::top(Val::Px((4.0 * scale).round()));
            despawn_children(&mut commands, footer_children);
            let editable_hints = [
                (PromptAction::Navigate, "Move"),
                (PromptAction::Confirm, "Toggle"),
                (PromptAction::Adjust, "Order"),
                (PromptAction::Reset, "Apply"),
                (PromptAction::Cancel, "Close"),
            ];
            let readonly_hints = [
                (PromptAction::Navigate, "Move"),
                (PromptAction::Cancel, "Close"),
            ];
            let hints: &[(PromptAction, &str)] = if mods.title_state().settings_writable
                && mods
                    .cached_view()
                    .is_some_and(|v| v.rows.iter().any(|r| r.toggle.is_some()))
            {
                &editable_hints
            } else {
                &readonly_hints
            };
            let glyphs = settings.input.controller_glyphs;
            commands.entity(footer_entity).with_children(|parent| {
                spawn_prompt_footer(parent, glyphs, hints, &font, scale * 0.92);
            });
        }

        mods.dirty_layout = false;
    }

    if let Ok((mut st_node, mut st_text, mut st_fade)) = ui.status_q.single_mut() {
        if let Some(notice) = mods.status_notice() {
            st_node.display = Display::Flex;
            if st_text.0 != notice {
                st_text.0 = notice.to_owned();
            }
            let color = match mods.status_tone() {
                StatusTone::Error => TEXT_ERROR,
                StatusTone::Prompt | StatusTone::Info => TEXT_CYAN,
            };
            st_fade.text = Some(color);
        } else {
            st_node.display = Display::None;
        }
    }
}

pub(super) fn sync_mods_chrome_scale_system(
    shell: Res<ShellState>,
    mut mods: ResMut<ModsState>,
    mut ui: ModsChromeScaleUi<'_, '_>,
) {
    if !mods.is_visible() {
        return;
    }
    let scale = mods_modal_scale(mods.last_viewport, shell.settings().graphics.ui_scale_pct);
    if (mods.last_chrome_scale - scale).abs() < 1e-4 {
        return;
    }
    mods.last_chrome_scale = scale;

    for (base, mut font) in &mut ui.scaled_text_q {
        font.font_size = FontSize::Px(scaled_font(base.0, scale));
    }
    for mut node in &mut ui.divider_q {
        node.height = Val::Px((1.0 * scale).round().clamp(1.0, 2.0));
    }
    for mut node in &mut ui.actions_bar_q {
        node.column_gap = Val::Px((10.0 * scale).round());
        node.row_gap = Val::Px((6.0 * scale).round());
    }
    let (primary_style, _, _, _) = menu_row_style(true, scale);
    let (rest_style, _, _, _) = menu_row_style(false, scale);
    let pad = UiRect::axes(
        Val::Px((12.0 * scale).round()),
        Val::Px((7.0 * scale).round()),
    );
    for (mut node, is_reload, is_close) in &mut ui.action_btns_q {
        let primary = is_reload.is_some() || is_close.is_some();
        node.padding = pad;
        node.border = if primary {
            primary_style.border
        } else {
            rest_style.border
        };
        node.border_radius = rest_style.border_radius;
        node.width = Val::Auto;
        node.flex_grow = if is_close.is_some() { 1.0 } else { 0.0 };
    }
}

pub(super) fn sync_mods_rows_system(
    shell: Res<ShellState>,
    mut mods: ResMut<ModsState>,
    mut ui: ModsRowsUi<'_, '_>,
) {
    if !mods.is_visible() {
        return;
    }
    let scale = mods_modal_scale(mods.last_viewport, shell.settings().graphics.ui_scale_pct);
    let selected_idx = mods.selected_index();
    let row_count = mods.cached_view().map_or(0, |v| v.rows.len());

    if mods.dirty_focus {
        for (card, mut node, mut fade) in &mut ui.row_cards_q {
            let selected = selected_idx == Some(card.0);
            let (styled, bg, border, _) = menu_row_style(selected, scale);
            node.border = styled.border;
            fade.bg = Some(bg.0);
            fade.border = Some(border.top);
        }
        mods.dirty_focus = false;
    }

    let rebuilt_this_frame = std::mem::take(&mut mods.layout_rebuilt_this_frame);
    if rebuilt_this_frame {
        // PostUpdate has not laid out rebuilt rows yet; keep `scroll_to_focused`
        // armed until the next frame so `ComputedNode` reflects updated cards.
        if let Ok((mut scroll_pos, _)) = ui.scroll_q.single_mut() {
            scroll_pos.y = mods.scroll_y;
        }
    } else if mods.scroll_to_focused && row_count > 0 {
        let focused = selected_idx.unwrap_or(0);
        let ratio = (focused as f32) / (row_count.saturating_sub(1).max(1) as f32);
        if let Ok((mut scroll_pos, computed)) = ui.scroll_q.single_mut()
            && !computed.is_empty()
            && computed.inverse_scale_factor > 0.0
        {
            let max_scroll = ((computed.content_size.y - computed.size.y)
                * computed.inverse_scale_factor)
                .max(0.0);
            mods.scroll_y = (ratio * max_scroll).clamp(0.0, max_scroll);
            scroll_pos.y = mods.scroll_y;
            mods.scroll_to_focused = false;
        }
    } else if let Ok((mut scroll_pos, computed)) = ui.scroll_q.single_mut() {
        if !computed.is_empty() && computed.inverse_scale_factor > 0.0 {
            let max_scroll = ((computed.content_size.y - computed.size.y)
                * computed.inverse_scale_factor)
                .max(0.0);
            mods.scroll_y = mods.scroll_y.clamp(0.0, max_scroll);
        }
        scroll_pos.y = mods.scroll_y;
    }
}

pub(super) fn sync_mods_fade_system(
    mods: Res<ModsState>,
    roots_q: Query<Entity, With<ModsOverlayRoot>>,
    children_q: Query<&Children>,
    mut fade_q: Query<FadeTargetItem<'_>>,
) {
    if !mods.is_visible() {
        return;
    }
    let alpha = mods.transition.eased_alpha();
    for root in &roots_q {
        apply_subtree_fade(root, alpha, &children_q, &mut fade_q);
    }
}
