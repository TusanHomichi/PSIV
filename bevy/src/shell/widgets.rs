//! Reusable Slate-Indigo Glass Bevy UI widget builders shared across shell overlays.

use bevy::prelude::*;
use psiv_data::settings::ControllerGlyphs;

use super::font::ShellFont;
use super::nav::{PromptAction, prompt_keycap};
use super::theme::{
    BADGE_BG, BORDER_FOCUS, BORDER_GLASS, DIVIDER_COLOR, GLASS_PANEL_BG, GLASS_SURFACE,
    GLASS_SURFACE_FOCUS, OverlayBounds, TEXT_GOLD, TEXT_MUTED, TEXT_SECTION, TEXT_WHITE,
    scaled_border_width, scaled_font, scaled_radius,
};

/// Stores un-faded base colors for overlay widgets so [`PanelTransition`](super::theme::PanelTransition)
/// alpha fades modulate backgrounds, borders, and labels uniformly without losing focus colors.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq)]
pub struct ShellFadeColor {
    pub bg: Option<Color>,
    pub border: Option<Color>,
    pub text: Option<Color>,
}

/// Query item used by overlay fade systems to modulate base colors uniformly.
pub(crate) type FadeTargetItem<'a> = (
    &'a ShellFadeColor,
    Option<&'a mut BackgroundColor>,
    Option<&'a mut BorderColor>,
    Option<&'a mut TextColor>,
);

/// Applies `alpha` across all descendants of `root` carrying [`ShellFadeColor`]
/// without affecting sibling overlays.
pub(crate) fn apply_subtree_fade(
    root: Entity,
    alpha: f32,
    children_q: &Query<&Children>,
    fade_q: &mut Query<FadeTargetItem<'_>>,
) {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Ok((base, bg, border, text)) = fade_q.get_mut(entity) {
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
        if let Ok(children) = children_q.get(entity) {
            stack.extend(children.iter());
        }
    }
}

impl ShellFadeColor {
    /// Stores only a base background color.
    #[must_use]
    pub const fn bg(color: Color) -> Self {
        Self {
            bg: Some(color),
            border: None,
            text: None,
        }
    }

    /// Stores base background and border colors.
    #[must_use]
    pub const fn surface(bg: Color, border: Color) -> Self {
        Self {
            bg: Some(bg),
            border: Some(border),
            text: None,
        }
    }

    /// Stores only a base text color.
    #[must_use]
    pub const fn text(color: Color) -> Self {
        Self {
            bg: None,
            border: None,
            text: Some(color),
        }
    }
}

/// Recursively despawns existing `children` inside a rebuildable UI container.
pub(crate) fn despawn_children(commands: &mut Commands, children: Option<&Children>) {
    if let Some(children) = children {
        for child in children.iter() {
            commands.entity(child).despawn();
        }
    }
}

/// Full-viewport modal/drawer backdrop scrim node.
#[must_use]
pub fn scrim_node(tint: Color, z_index: i32) -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(0.0),
            top: Val::Px(0.0),
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        BackgroundColor(tint),
        GlobalZIndex(z_index),
    )
}

/// Full-height left side drawer panel matching Godot's 38% drawer layout.
#[must_use]
pub fn drawer_panel_node(bounds: OverlayBounds, scale: f32) -> impl Bundle {
    let bw = scaled_border_width(1, scale);
    (
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(bounds.panel_rect.x),
            top: Val::Px(bounds.panel_rect.y),
            width: Val::Px(bounds.panel_rect.width),
            height: Val::Percent(100.0),
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px((10.0 * scale).round()),
            padding: UiRect::axes(
                Val::Px((18.0 * scale).round()),
                Val::Px((16.0 * scale).round()),
            ),
            border: UiRect::right(Val::Px(bw)),
            ..default()
        },
        BackgroundColor(bounds.panel_bg),
        BorderColor::all(BORDER_GLASS),
        ShellFadeColor::surface(bounds.panel_bg, BORDER_GLASS),
    )
}

/// Centered modal glass panel for Options, Mods manager, and Setup screens.
#[must_use]
pub fn modal_panel_node(bounds: OverlayBounds, scale: f32) -> impl Bundle {
    let bw = scaled_border_width(1, scale);
    let radius = scaled_radius(10.0, scale);
    (
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(bounds.panel_rect.x),
            top: Val::Px(bounds.panel_rect.y),
            width: Val::Px(bounds.panel_rect.width),
            height: Val::Px(bounds.panel_rect.height),
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px((10.0 * scale).round()),
            padding: UiRect::axes(
                Val::Px((20.0 * scale).round()),
                Val::Px((18.0 * scale).round()),
            ),
            border: UiRect::all(Val::Px(bw)),
            border_radius: BorderRadius::all(Val::Px(radius)),
            ..default()
        },
        BackgroundColor(GLASS_PANEL_BG),
        BorderColor::all(BORDER_GLASS),
        ShellFadeColor::surface(GLASS_PANEL_BG, BORDER_GLASS),
    )
}

/// Crisp 1 px hairline divider matching the glass border palette.
#[must_use]
pub fn divider_node(scale: f32) -> impl Bundle {
    (
        Node {
            width: Val::Percent(100.0),
            height: Val::Px((1.0 * scale).round().clamp(1.0, 2.0)),
            ..default()
        },
        BackgroundColor(DIVIDER_COLOR),
        ShellFadeColor::bg(DIVIDER_COLOR),
    )
}

/// Styled UI label using PSIV's built-in crisp pixel font.
#[must_use]
pub fn text_bundle(
    text: impl Into<String>,
    font: &ShellFont,
    size_px: f32,
    color: Color,
) -> impl Bundle {
    (
        Text::new(text),
        font.text_font(size_px),
        TextColor(color),
        ShellFadeColor::text(color),
    )
}

/// Returns Slate-Indigo Glass button card styling for focused vs resting menu rows.
#[must_use]
pub fn menu_row_style(selected: bool, scale: f32) -> (Node, BackgroundColor, BorderColor, Color) {
    let bw = if selected {
        scaled_border_width(2, scale)
    } else {
        scaled_border_width(1, scale)
    };
    let radius = scaled_radius(8.0, scale);
    let node = Node {
        width: Val::Percent(100.0),
        padding: UiRect::axes(
            Val::Px((16.0 * scale).round()),
            Val::Px((9.0 * scale).round()),
        ),
        border: UiRect::all(Val::Px(bw)),
        border_radius: BorderRadius::all(Val::Px(radius)),
        align_items: AlignItems::Center,
        ..default()
    };
    let bg = BackgroundColor(if selected {
        GLASS_SURFACE_FOCUS
    } else {
        GLASS_SURFACE
    });
    let border = BorderColor::all(if selected { BORDER_FOCUS } else { BORDER_GLASS });
    let text_color = if selected { TEXT_GOLD } else { TEXT_WHITE };
    (node, bg, border, text_color)
}

/// Compact description / notice card box positioned above the prompt footer.
#[must_use]
pub fn description_box_node(scale: f32) -> impl Bundle {
    let bw = scaled_border_width(1, scale);
    let radius = scaled_radius(6.0, scale);
    (
        Node {
            width: Val::Percent(100.0),
            padding: UiRect::axes(
                Val::Px((12.0 * scale).round()),
                Val::Px((8.0 * scale).round()),
            ),
            border: UiRect::all(Val::Px(bw)),
            border_radius: BorderRadius::all(Val::Px(radius)),
            ..default()
        },
        BackgroundColor(GLASS_SURFACE),
        BorderColor::all(BORDER_GLASS),
        ShellFadeColor::surface(GLASS_SURFACE, BORDER_GLASS),
    )
}

/// Spawns an uppercase section header paired with a 1 px extending hairline.
pub fn spawn_section_header(
    parent: &mut ChildSpawnerCommands,
    title: &str,
    font: &ShellFont,
    scale: f32,
) {
    parent
        .spawn(Node {
            width: Val::Percent(100.0),
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px((8.0 * scale).round()),
            ..default()
        })
        .with_children(|row| {
            row.spawn(text_bundle(
                title.to_ascii_uppercase(),
                font,
                scaled_font(11, scale),
                TEXT_SECTION,
            ));
            row.spawn((
                Node {
                    flex_grow: 1.0,
                    height: Val::Px((1.0 * scale).round().clamp(1.0, 2.0)),
                    ..default()
                },
                BackgroundColor(BORDER_GLASS),
                ShellFadeColor::bg(BORDER_GLASS),
            ));
        });
}

/// Spawns a horizontal footer strip of keycap badges and action labels.
pub fn spawn_prompt_footer(
    parent: &mut ChildSpawnerCommands,
    glyphs: ControllerGlyphs,
    hints: &[(PromptAction, &str)],
    font: &ShellFont,
    scale: f32,
) {
    let bw = scaled_border_width(1, scale);
    let badge_radius = scaled_radius(4.0, scale);
    let mut bar = parent.spawn(Node {
        width: Val::Percent(100.0),
        flex_direction: FlexDirection::Row,
        flex_wrap: FlexWrap::Wrap,
        align_items: AlignItems::Center,
        column_gap: Val::Px((12.0 * scale).round()),
        row_gap: Val::Px((6.0 * scale).round()),
        ..default()
    });
    bar.with_children(|strip| {
        for &(action, caption) in hints {
            strip
                .spawn(Node {
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px((5.0 * scale).round()),
                    ..default()
                })
                .with_children(|item| {
                    item.spawn((
                        Node {
                            padding: UiRect::axes(
                                Val::Px((6.0 * scale).round()),
                                Val::Px((2.0 * scale).round()),
                            ),
                            border: UiRect::all(Val::Px(bw)),
                            border_radius: BorderRadius::all(Val::Px(badge_radius)),
                            ..default()
                        },
                        BackgroundColor(BADGE_BG),
                        BorderColor::all(BORDER_GLASS),
                        ShellFadeColor::surface(BADGE_BG, BORDER_GLASS),
                    ))
                    .with_child(text_bundle(
                        prompt_keycap(glyphs, action),
                        font,
                        scaled_font(11, scale),
                        TEXT_GOLD,
                    ));
                    item.spawn(text_bundle(
                        caption,
                        font,
                        scaled_font(12, scale),
                        TEXT_MUTED,
                    ));
                });
        }
    });
}
