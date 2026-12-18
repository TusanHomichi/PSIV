//! Dynamic Bevy UI rebuilding, drawer/modal layout transitions, in-place
//! value/focus updates, scrolling, and subtree fading for `OptionsOverlay`.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use psiv_shell::options_model::{OptionsTab, RowControl, format_binding_slot, rows_for_tab};
use psiv_shell::options_nav::close_button_label;

use super::rows::{
    effective_scale, format_deadzone_readout, rebuild_rows, rebuild_tabs, slider_pct, slot_style,
    tab_colors,
};
use super::{
    DEFAULT_VIEWPORT, OptionsActionsBar, OptionsBindingSlotButton, OptionsBindingSlotLabel,
    OptionsCloseButton, OptionsCloseLabel, OptionsDeadzoneFill, OptionsDeadzoneLabel,
    OptionsDeadzoneMarker, OptionsDescriptionBox, OptionsDescriptionText, OptionsFooter,
    OptionsHeaderBadge, OptionsHeaderDivider, OptionsOverlayRoot, OptionsPanel,
    OptionsResetTabButton, OptionsRowButton, OptionsRowLabel, OptionsRowModifiedDot,
    OptionsRowStepButton, OptionsRowValueText, OptionsRowsList, OptionsRowsScroll,
    OptionsScaledText, OptionsSliderFill, OptionsState, OptionsStatusText, OptionsTabButton,
    OptionsTabLabel, OptionsTabsBar, OptionsTogglePill, OptionsToggleText, StatusTone,
};
use crate::shell::font::ShellFont;
use crate::shell::nav::PromptAction;
use crate::shell::pause_drawer::ShellState;
use crate::shell::theme::{
    BORDER_GLASS, GLASS_DRAWER_BG, GLASS_PANEL_BG, PILL_OFF_BG, PILL_ON_BG, SCRIM_DRAWER,
    SCRIM_MODAL, TEXT_CYAN, TEXT_ERROR, TEXT_GREEN, scaled_border_width, scaled_font,
    scaled_radius,
};
use crate::shell::widgets::{
    FadeTargetItem, ShellFadeColor, apply_subtree_fade, despawn_children, menu_row_style,
    spawn_prompt_footer,
};

type PanelFilter = (With<OptionsPanel>, Without<OptionsOverlayRoot>);
type BadgeFilter = (
    With<OptionsHeaderBadge>,
    Without<OptionsOverlayRoot>,
    Without<OptionsPanel>,
);
type TabsBarFilter = (
    With<OptionsTabsBar>,
    Without<OptionsOverlayRoot>,
    Without<OptionsPanel>,
    Without<OptionsHeaderBadge>,
);
type ListFilter = (
    With<OptionsRowsList>,
    Without<OptionsOverlayRoot>,
    Without<OptionsPanel>,
    Without<OptionsHeaderBadge>,
    Without<OptionsTabsBar>,
);
type DescFilter = (
    With<OptionsDescriptionText>,
    Without<OptionsOverlayRoot>,
    Without<OptionsPanel>,
    Without<OptionsHeaderBadge>,
    Without<OptionsTabsBar>,
    Without<OptionsRowsList>,
);
type StatusFilter = (
    With<OptionsStatusText>,
    Without<OptionsOverlayRoot>,
    Without<OptionsPanel>,
    Without<OptionsHeaderBadge>,
    Without<OptionsTabsBar>,
    Without<OptionsRowsList>,
    Without<OptionsDescriptionText>,
);
type FooterFilter = (
    With<OptionsFooter>,
    Without<OptionsOverlayRoot>,
    Without<OptionsPanel>,
    Without<OptionsHeaderBadge>,
    Without<OptionsTabsBar>,
    Without<OptionsRowsList>,
    Without<OptionsDescriptionText>,
    Without<OptionsStatusText>,
);
type CloseLabelFilter = (
    With<OptionsCloseLabel>,
    Without<OptionsOverlayRoot>,
    Without<OptionsPanel>,
    Without<OptionsHeaderBadge>,
    Without<OptionsTabsBar>,
    Without<OptionsRowsList>,
    Without<OptionsDescriptionText>,
    Without<OptionsStatusText>,
    Without<OptionsFooter>,
);

#[derive(SystemParam)]
pub(super) struct OptionsChromeUi<'w, 's> {
    root_q:
        Query<'w, 's, (&'static mut Node, &'static mut BackgroundColor), With<OptionsOverlayRoot>>,
    panel_q: Query<'w, 's, (&'static mut Node, &'static mut ShellFadeColor), PanelFilter>,
    badge_q: Query<'w, 's, &'static mut Node, BadgeFilter>,
    tabs_q: Query<'w, 's, (Entity, &'static mut Node, Option<&'static Children>), TabsBarFilter>,
    list_q: Query<'w, 's, (Entity, &'static mut Node, Option<&'static Children>), ListFilter>,
    desc_q: Query<'w, 's, &'static mut Text, DescFilter>,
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
    footer_q: Query<'w, 's, (Entity, &'static mut Node, Option<&'static Children>), FooterFilter>,
    close_label_q: Query<'w, 's, &'static mut Text, CloseLabelFilter>,
}

type TabLabelFilter = (With<OptionsTabLabel>, Without<OptionsTabButton>);
type RowBtnFilter = (Without<OptionsTabButton>, Without<OptionsTabLabel>);
type RowLabelFilter = (
    Without<OptionsTabButton>,
    Without<OptionsTabLabel>,
    Without<OptionsRowButton>,
);
type RowValueFilter = (
    Without<OptionsTabButton>,
    Without<OptionsRowButton>,
    Without<OptionsRowLabel>,
    Without<OptionsRowModifiedDot>,
    Without<OptionsToggleText>,
    Without<OptionsBindingSlotLabel>,
    Without<OptionsDeadzoneLabel>,
);
type RowModFilter = (
    Without<OptionsTabButton>,
    Without<OptionsRowButton>,
    Without<OptionsRowLabel>,
    Without<OptionsRowValueText>,
    Without<OptionsToggleText>,
    Without<OptionsBindingSlotLabel>,
    Without<OptionsDeadzoneLabel>,
);
type SliderFillFilter = (
    Without<OptionsTabButton>,
    Without<OptionsRowButton>,
    Without<OptionsRowStepButton>,
    Without<OptionsBindingSlotButton>,
);
type TogglePillFilter = (
    Without<OptionsTabButton>,
    Without<OptionsTabLabel>,
    Without<OptionsRowButton>,
    Without<OptionsRowLabel>,
);
type ToggleTextFilter = (
    Without<OptionsRowValueText>,
    Without<OptionsRowModifiedDot>,
    Without<OptionsBindingSlotLabel>,
    Without<OptionsDeadzoneLabel>,
);
type SlotBtnFilter = (
    Without<OptionsTabButton>,
    Without<OptionsTabLabel>,
    Without<OptionsRowButton>,
    Without<OptionsRowLabel>,
    Without<OptionsSliderFill>,
    Without<OptionsTogglePill>,
);
type SlotLabelFilter = (
    Without<OptionsTabButton>,
    Without<OptionsTabLabel>,
    Without<OptionsRowButton>,
    Without<OptionsRowLabel>,
    Without<OptionsRowValueText>,
    Without<OptionsRowModifiedDot>,
    Without<OptionsTogglePill>,
    Without<OptionsToggleText>,
    Without<OptionsBindingSlotButton>,
);
type DeadzoneFillFilter = (
    With<OptionsDeadzoneFill>,
    Without<OptionsTabButton>,
    Without<OptionsTabLabel>,
    Without<OptionsRowButton>,
    Without<OptionsRowLabel>,
    Without<OptionsSliderFill>,
    Without<OptionsTogglePill>,
    Without<OptionsBindingSlotButton>,
    Without<OptionsBindingSlotLabel>,
);
type DeadzoneMarkerFilter = (
    With<OptionsDeadzoneMarker>,
    Without<OptionsTabButton>,
    Without<OptionsRowButton>,
    Without<OptionsSliderFill>,
    Without<OptionsBindingSlotButton>,
    Without<OptionsDeadzoneFill>,
);
type DeadzoneLabelFilter = (
    With<OptionsDeadzoneLabel>,
    Without<OptionsRowValueText>,
    Without<OptionsRowModifiedDot>,
    Without<OptionsToggleText>,
    Without<OptionsBindingSlotLabel>,
);

#[derive(SystemParam)]
pub(super) struct OptionsRowsUi<'w, 's> {
    tab_btns_q: Query<
        'w,
        's,
        (
            &'static OptionsTabButton,
            &'static mut Node,
            &'static mut ShellFadeColor,
            Option<&'static Children>,
        ),
    >,
    tab_labels_q: Query<'w, 's, &'static mut ShellFadeColor, TabLabelFilter>,
    row_btns_q: Query<
        'w,
        's,
        (
            &'static OptionsRowButton,
            &'static mut Node,
            &'static mut ShellFadeColor,
        ),
        RowBtnFilter,
    >,
    row_labels_q:
        Query<'w, 's, (&'static OptionsRowLabel, &'static mut ShellFadeColor), RowLabelFilter>,
    row_value_q: Query<'w, 's, (&'static OptionsRowValueText, &'static mut Text), RowValueFilter>,
    row_mod_q: Query<'w, 's, (&'static OptionsRowModifiedDot, &'static mut Text), RowModFilter>,
    slider_fill_q: Query<'w, 's, (&'static OptionsSliderFill, &'static mut Node), SliderFillFilter>,
    toggle_pill_q:
        Query<'w, 's, (&'static OptionsTogglePill, &'static mut ShellFadeColor), TogglePillFilter>,
    toggle_text_q: Query<'w, 's, (&'static OptionsToggleText, &'static mut Text), ToggleTextFilter>,
    slot_btn_q: Query<
        'w,
        's,
        (
            &'static OptionsBindingSlotButton,
            &'static mut Node,
            &'static mut ShellFadeColor,
        ),
        SlotBtnFilter,
    >,
    slot_label_q: Query<
        'w,
        's,
        (
            &'static OptionsBindingSlotLabel,
            &'static mut Text,
            &'static mut ShellFadeColor,
        ),
        SlotLabelFilter,
    >,
    deadzone_fill_q:
        Query<'w, 's, (&'static mut Node, &'static mut ShellFadeColor), DeadzoneFillFilter>,
    deadzone_marker_q: Query<'w, 's, &'static mut Node, DeadzoneMarkerFilter>,
    deadzone_label_q: Query<'w, 's, &'static mut Text, DeadzoneLabelFilter>,
}

pub(super) fn sync_options_chrome_system(
    mut commands: Commands,
    time: Res<Time>,
    font: Res<ShellFont>,
    windows: Query<&Window, With<PrimaryWindow>>,
    shell: Res<ShellState>,
    mut options: ResMut<OptionsState>,
    mut ui: OptionsChromeUi<'_, '_>,
) {
    let dt = time.delta_secs();
    options.transition.tick(dt);
    let visible = options.is_visible();
    let alpha = options.transition.eased_alpha();
    let is_drawer = options.is_drawer();

    for (mut root_node, mut root_bg) in &mut ui.root_q {
        root_node.display = if visible {
            Display::Flex
        } else {
            Display::None
        };
        let base_scrim = if is_drawer { SCRIM_DRAWER } else { SCRIM_MODAL };
        root_bg.0 = base_scrim.with_alpha(base_scrim.alpha() * alpha);
    }

    if !visible {
        return;
    }

    options.sync_from_settings(shell.settings());

    let viewport = windows
        .single()
        .map_or(DEFAULT_VIEWPORT, |w| w.resolution.size());
    if (viewport - options.last_viewport).length_squared() > 0.5 {
        options.last_viewport = viewport;
        options.snap_rect(viewport);
        options.dirty_layout = true;
    }
    options.tick_rect(dt);

    let scale = effective_scale(viewport, shell.settings(), is_drawer);
    let rect = options.rect_current;
    let slide = options.transition.slide_offset_px();
    let panel_left = if is_drawer { rect.x - slide } else { rect.x };
    let panel_top = if is_drawer { rect.y } else { rect.y + slide };
    let panel_bg = if is_drawer {
        GLASS_DRAWER_BG
    } else {
        GLASS_PANEL_BG
    };
    let bw = scaled_border_width(1, scale);
    let rad = if is_drawer {
        0.0
    } else {
        scaled_radius(10.0, scale)
    };

    for (mut pnode, mut pfade) in &mut ui.panel_q {
        pnode.left = Val::Px(panel_left);
        pnode.top = Val::Px(panel_top);
        pnode.width = Val::Px(rect.width);
        pnode.height = Val::Px(rect.height);
        pnode.row_gap = Val::Px((8.0 * scale).round());
        pnode.padding = UiRect::axes(
            Val::Px((if is_drawer { 16.0 } else { 22.0 } * scale).round()),
            Val::Px((if is_drawer { 14.0 } else { 18.0 } * scale).round()),
        );
        pnode.border = if is_drawer {
            UiRect::right(Val::Px(bw))
        } else {
            UiRect::all(Val::Px(bw))
        };
        pnode.border_radius = BorderRadius::all(Val::Px(rad));
        *pfade = ShellFadeColor::surface(panel_bg, BORDER_GLASS);
    }

    for mut bnode in &mut ui.badge_q {
        bnode.display = if is_drawer {
            Display::Flex
        } else {
            Display::None
        };
    }

    let settings = shell.settings();
    let tab = options.tab();
    let rows = rows_for_tab(settings, tab, options.monitor_count());
    options.nav.clamp_row(rows.len());

    options.layout_rebuilt_this_frame = options.dirty_layout;
    if options.dirty_layout {
        if let Ok((tabs_entity, mut tabs_node, tabs_children)) = ui.tabs_q.single_mut() {
            tabs_node.column_gap = Val::Px((6.0 * scale).round());
            despawn_children(&mut commands, tabs_children);
            commands
                .entity(tabs_entity)
                .with_children(|parent| rebuild_tabs(parent, tab, &font, scale));
        }

        if let Ok((list_entity, mut list_node, list_children)) = ui.list_q.single_mut() {
            list_node.row_gap = Val::Px((6.0 * scale).round());
            despawn_children(&mut commands, list_children);
            commands.entity(list_entity).with_children(|parent| {
                rebuild_rows(parent, &rows, settings, &options, &font, scale)
            });
        }

        if let Ok((footer_entity, mut footer_node, footer_children)) = ui.footer_q.single_mut() {
            footer_node.padding = UiRect::top(Val::Px((4.0 * scale).round()));
            despawn_children(&mut commands, footer_children);
            let glyphs = settings.input.controller_glyphs;
            let drawer_hints = [
                (PromptAction::PrevNextTab, "Tab"),
                (PromptAction::Navigate, "Move"),
                (PromptAction::Adjust, "Edit"),
                (PromptAction::Reset, "Reset"),
                (PromptAction::Cancel, "Close"),
            ];
            let controls_hints = [
                (PromptAction::PrevNextTab, "Tab"),
                (PromptAction::Navigate, "Move"),
                (PromptAction::Confirm, "Bind"),
                (PromptAction::Clear, "Clear 2"),
                (PromptAction::Reset, "Reset"),
                (PromptAction::Cancel, "Close"),
            ];
            let hints: &[(PromptAction, &str)] = if tab == OptionsTab::Controls {
                &controls_hints
            } else {
                &drawer_hints
            };
            commands.entity(footer_entity).with_children(|parent| {
                spawn_prompt_footer(parent, glyphs, hints, &font, scale * 0.92);
            });
        }

        if let Ok(mut close_label) = ui.close_label_q.single_mut() {
            close_label.0 = close_button_label(settings.input.controller_glyphs).to_owned();
        }
        options.dirty_layout = false;
    }

    if let Some(focused_row) = rows.get(options.focused_row())
        && let Ok(mut desc_text) = ui.desc_q.single_mut()
        && desc_text.0 != focused_row.description
    {
        desc_text.0 = focused_row.description.to_owned();
    }

    if let Ok((mut st_node, mut st_text, mut st_fade)) = ui.status_q.single_mut() {
        if let Some(notice) = options.status_notice() {
            st_node.display = Display::Flex;
            if st_text.0 != notice {
                st_text.0 = notice.to_owned();
            }
            let color = match options.status_tone {
                StatusTone::Error => TEXT_ERROR,
                StatusTone::Prompt => TEXT_CYAN,
                StatusTone::Info => TEXT_GREEN,
            };
            st_fade.text = Some(color);
        } else {
            st_node.display = Display::None;
        }
    }
}

pub(super) fn sync_options_values_system(
    shell: Res<ShellState>,
    mut options: ResMut<OptionsState>,
    mut ui: OptionsRowsUi<'_, '_>,
    mut scroll_q: Query<(&mut ScrollPosition, &ComputedNode), With<OptionsRowsScroll>>,
) {
    if !options.is_visible() {
        return;
    }
    let settings = shell.settings();
    let tab = options.tab();
    let rows = rows_for_tab(settings, tab, options.monitor_count());
    let focused_row = options.focused_row();
    let viewport = options.last_viewport;
    let scale = effective_scale(viewport, settings, options.is_drawer());

    if options.dirty_values {
        for (tbtn, mut node, mut fade, children) in &mut ui.tab_btns_q {
            let active = tbtn.0 == tab;
            let (bg, border, fg) = tab_colors(active);
            node.border = UiRect::all(Val::Px(scaled_border_width(1, scale)));
            fade.bg = Some(bg.0);
            fade.border = Some(border.top);
            if let Some(children) = children {
                for child in children.iter() {
                    if let Ok(mut label_fade) = ui.tab_labels_q.get_mut(child) {
                        label_fade.text = Some(fg);
                    }
                }
            }
        }

        for (rbtn, mut node, mut fade) in &mut ui.row_btns_q {
            let (styled, bg, border, _) = menu_row_style(rbtn.0 == focused_row, scale);
            node.border = styled.border;
            fade.bg = Some(bg.0);
            fade.border = Some(border.top);
        }

        for (rlbl, mut fade) in &mut ui.row_labels_q {
            let (_, _, _, fg) = menu_row_style(rlbl.0 == focused_row, scale);
            fade.text = Some(fg);
        }

        for (val_txt, mut text) in &mut ui.row_value_q {
            if let Some(row) = rows.get(val_txt.0)
                && text.0 != row.value
            {
                text.0 = row.value.clone();
            }
        }

        for (mod_dot, mut text) in &mut ui.row_mod_q {
            if let Some(row) = rows.get(mod_dot.0) {
                let want = if row.is_default { "" } else { "*" };
                if text.0 != want {
                    text.0 = want.to_owned();
                }
            }
        }

        for (fill, mut node) in &mut ui.slider_fill_q {
            if let Some(RowControl::Slider {
                min, max, value, ..
            }) = rows.get(fill.0).map(|r| r.control)
            {
                node.width = Val::Percent(slider_pct(min, max, value));
            }
        }

        for (pill, mut fade) in &mut ui.toggle_pill_q {
            if let Some(RowControl::Toggle(on)) = rows.get(pill.0).map(|r| r.control) {
                fade.bg = Some(if on { PILL_ON_BG } else { PILL_OFF_BG });
            }
        }

        for (ttxt, mut text) in &mut ui.toggle_text_q {
            if let Some(row) = rows.get(ttxt.0)
                && text.0 != row.value
            {
                text.0 = row.value.clone();
            }
        }

        for (sbtn, mut node, mut fade) in &mut ui.slot_btn_q {
            if let Some(row) = rows.get(sbtn.row)
                && let RowControl::Binding { action } = row.control
            {
                let listening = options
                    .listening_rebind()
                    .is_some_and(|l| l.matches(action, sbtn.slot));
                let focused = sbtn.row == focused_row && options.binding_slot() == sbtn.slot;
                let (bw, bg, border, _) = slot_style(listening, focused, !row.is_default, scale);
                node.border = UiRect::all(bw);
                fade.bg = Some(bg.0);
                fade.border = Some(border.top);
            }
        }

        for (slbl, mut text, mut fade) in &mut ui.slot_label_q {
            if let Some(row) = rows.get(slbl.row)
                && let RowControl::Binding { action } = row.control
            {
                let listening = options
                    .listening_rebind()
                    .is_some_and(|l| l.matches(action, slbl.slot));
                let focused = slbl.row == focused_row && options.binding_slot() == slbl.slot;
                let (_, _, _, fg) = slot_style(listening, focused, !row.is_default, scale);
                let want = if listening {
                    format!("{}: [Press key/btn...]", slbl.slot.index() + 1)
                } else {
                    format!(
                        "{}: {}",
                        slbl.slot.index() + 1,
                        format_binding_slot(settings, action, slbl.slot)
                    )
                };
                if text.0 != want {
                    text.0 = want;
                }
                fade.text = Some(fg);
            }
        }

        let (stick_pct, dz_color, dz_readout) = format_deadzone_readout(&options, settings);
        for (mut node, mut fade) in &mut ui.deadzone_fill_q {
            node.width = Val::Percent(stick_pct);
            fade.bg = Some(dz_color);
        }
        for mut node in &mut ui.deadzone_marker_q {
            node.left = Val::Percent(f32::from(settings.input.deadzone_pct).clamp(0.0, 99.0));
        }
        for mut text in &mut ui.deadzone_label_q {
            text.0 = dz_readout.clone();
        }

        options.dirty_values = false;
    }

    let rebuilt_this_frame = std::mem::take(&mut options.layout_rebuilt_this_frame);
    if rebuilt_this_frame {
        // PostUpdate has not laid out rebuilt rows yet; keep `scroll_to_focused` armed
        // until the next frame so `ComputedNode` reflects the new tab content.
        if let Ok((mut scroll_pos, _)) = scroll_q.single_mut() {
            scroll_pos.y = options.scroll_y;
        }
    } else if options.scroll_to_focused && !rows.is_empty() {
        let ratio = (focused_row as f32) / (rows.len().saturating_sub(1).max(1) as f32);
        if let Ok((mut scroll_pos, computed)) = scroll_q.single_mut()
            && !computed.is_empty()
            && computed.inverse_scale_factor > 0.0
        {
            let max_scroll = ((computed.content_size.y - computed.size.y)
                * computed.inverse_scale_factor)
                .max(0.0);
            options.scroll_y = (ratio * max_scroll).clamp(0.0, max_scroll);
            scroll_pos.y = options.scroll_y;
            options.scroll_to_focused = false;
        }
    } else if let Ok((mut scroll_pos, computed)) = scroll_q.single_mut() {
        if !computed.is_empty() && computed.inverse_scale_factor > 0.0 {
            let max_scroll = ((computed.content_size.y - computed.size.y)
                * computed.inverse_scale_factor)
                .max(0.0);
            options.scroll_y = options.scroll_y.clamp(0.0, max_scroll);
        }
        scroll_pos.y = options.scroll_y;
    }
}

type DividerScaleFilter = (With<OptionsHeaderDivider>, Without<OptionsHeaderBadge>);
type DescBoxScaleFilter = (
    With<OptionsDescriptionBox>,
    Without<OptionsHeaderBadge>,
    Without<OptionsHeaderDivider>,
);
type ActionsBarScaleFilter = (
    With<OptionsActionsBar>,
    Without<OptionsHeaderBadge>,
    Without<OptionsHeaderDivider>,
    Without<OptionsDescriptionBox>,
);
type ActionButtonsScaleFilter = (
    Or<(With<OptionsResetTabButton>, With<OptionsCloseButton>)>,
    Without<OptionsHeaderBadge>,
    Without<OptionsHeaderDivider>,
    Without<OptionsDescriptionBox>,
    Without<OptionsActionsBar>,
);

#[derive(SystemParam)]
pub(super) struct OptionsChromeScaleUi<'w, 's> {
    scaled_text_q: Query<'w, 's, (&'static OptionsScaledText, &'static mut TextFont)>,
    badge_q: Query<'w, 's, &'static mut Node, With<OptionsHeaderBadge>>,
    divider_q: Query<'w, 's, &'static mut Node, DividerScaleFilter>,
    desc_box_q: Query<'w, 's, &'static mut Node, DescBoxScaleFilter>,
    actions_bar_q: Query<'w, 's, &'static mut Node, ActionsBarScaleFilter>,
    action_btns_q: Query<
        'w,
        's,
        (&'static mut Node, Option<&'static OptionsCloseButton>),
        ActionButtonsScaleFilter,
    >,
}

pub(super) fn sync_options_chrome_scale_system(
    shell: Res<ShellState>,
    mut options: ResMut<OptionsState>,
    mut ui: OptionsChromeScaleUi<'_, '_>,
) {
    if !options.is_visible() {
        return;
    }
    let scale = effective_scale(options.last_viewport, shell.settings(), options.is_drawer());
    if (options.last_chrome_scale - scale).abs() < 1e-4 {
        return;
    }
    options.last_chrome_scale = scale;

    for (base, mut font) in &mut ui.scaled_text_q {
        font.font_size = FontSize::Px(scaled_font(base.0, scale));
    }

    let bw = scaled_border_width(1, scale);
    for mut node in &mut ui.badge_q {
        node.padding = UiRect::axes(
            Val::Px((8.0 * scale).round()),
            Val::Px((3.0 * scale).round()),
        );
        node.border = UiRect::all(Val::Px(bw));
        node.border_radius = BorderRadius::all(Val::Px(scaled_radius(4.0, scale)));
    }
    for mut node in &mut ui.divider_q {
        node.height = Val::Px((1.0 * scale).round().clamp(1.0, 2.0));
    }
    for mut node in &mut ui.desc_box_q {
        node.padding = UiRect::axes(
            Val::Px((12.0 * scale).round()),
            Val::Px((8.0 * scale).round()),
        );
        node.border = UiRect::all(Val::Px(bw));
        node.border_radius = BorderRadius::all(Val::Px(scaled_radius(6.0, scale)));
    }
    for mut node in &mut ui.actions_bar_q {
        node.column_gap = Val::Px((8.0 * scale).round());
    }
    let (btn_style, _, _, _) = menu_row_style(false, scale);
    for (mut node, is_close) in &mut ui.action_btns_q {
        node.padding = btn_style.padding;
        node.border = btn_style.border;
        node.border_radius = btn_style.border_radius;
        node.width = Val::Auto;
        node.flex_grow = if is_close.is_some() { 1.0 } else { 0.0 };
    }
}

pub(super) fn sync_options_fade_system(
    options: Res<OptionsState>,
    roots_q: Query<Entity, With<OptionsOverlayRoot>>,
    children_q: Query<&Children>,
    mut fade_q: Query<FadeTargetItem<'_>>,
) {
    if !options.is_visible() {
        return;
    }
    let alpha = options.transition.eased_alpha();
    for root in &roots_q {
        apply_subtree_fade(root, alpha, &children_q, &mut fade_q);
    }
}
