//! Minimal top-left corner HUD badges (`TURBO`, `FPS`, `PAUSED`, `DEV`) backed
//! by [`psiv_shell::shell_hud`].

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use kit_bevy_shell::presentation::ThemePalette;
use kit_ui::UiTrustZone;
use psiv_data::settings::PlayerSettings;

pub use psiv_shell::shell_hud::{CornerHudInput, CornerHudSnapshot, FpsTracker};

use super::font::ShellFont;
use super::pause_drawer::ShellState;
use super::theme::{
    BORDER_FOCUS, BORDER_GLASS, GLASS_SURFACE, TEXT_CYAN, TEXT_GOLD, TEXT_WHITE,
    scaled_border_width, scaled_font, scaled_radius, ui_scale_factor,
};
use crate::keymap::InputBindings;
use crate::session_host::{HostUpdateSet, PsivSessionResource};
use crate::windowed::WindowStepControl;

/// Global UI z-index drawing the corner HUD below shell modal drawers.
pub const SHELL_HUD_Z_INDEX: i32 = 85;

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
enum BadgeSlot {
    Turbo,
    Fps,
    Paused,
    Dev,
}

/// Top-left HUD container anchored inside `ShellUiCamera`.
#[derive(Component)]
pub struct CornerHudRoot;

/// Compact card badge showing active turbo multiplier (`TURBO 2x..4x`).
#[derive(Component)]
pub struct CornerHudTurboCard;

/// Text label inside [`CornerHudTurboCard`].
#[derive(Component)]
pub struct CornerHudTurboLabel;

/// Compact card badge showing rolling FPS / frame-time readout.
#[derive(Component)]
pub struct CornerHudFpsCard;

/// Text label inside [`CornerHudFpsCard`].
#[derive(Component)]
pub struct CornerHudFpsLabel;

/// Compact card badge shown when paused on window unfocus.
#[derive(Component)]
pub struct CornerHudPausedCard;

/// Compact card badge showing `--dev` hot-reload auto/manual state.
#[derive(Component)]
pub struct CornerHudDevCard;

/// Text label inside [`CornerHudDevCard`].
#[derive(Component)]
pub struct CornerHudDevLabel;

/// Authoritative Bevy corner HUD state synchronized every frame.
#[derive(Resource, Debug, Clone, Default)]
pub struct CornerHudState {
    fps_tracker: FpsTracker,
    fps_enabled: bool,
    dev_enabled: bool,
    dev_auto_reload: bool,
    suppressed: bool,
    last_snapshot: CornerHudSnapshot,
    last_applied_scale: f32,
}

impl CornerHudState {
    /// Updates whether `--dev` mode and debounced auto-reload are active.
    pub fn set_dev_mode(&mut self, enabled: bool, auto_reload: bool) {
        self.dev_enabled = enabled;
        self.dev_auto_reload = auto_reload;
    }

    /// Suppresses HUD pills cleanly when verification neutrality is required.
    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
    }

    #[must_use]
    pub const fn snapshot(&self) -> &CornerHudSnapshot {
        &self.last_snapshot
    }

    #[must_use]
    pub fn fps_text(&self) -> &str {
        self.fps_tracker.text()
    }
}

fn spawn_badge_card(
    world: &mut World,
    root: Entity,
    slot: BadgeSlot,
    text: &str,
    text_color: Color,
    border: Color,
    font: &ShellFont,
) -> (Entity, Entity) {
    let label = world
        .spawn((
            slot,
            Text::new(text),
            font.text_font(12.0),
            TextColor(text_color),
        ))
        .id();
    let card = world
        .spawn((
            slot,
            Node {
                display: Display::None,
                padding: UiRect::axes(Val::Px(10.0), Val::Px(4.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(6.0)),
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(GLASS_SURFACE),
            BorderColor::all(border),
        ))
        .id();
    world.entity_mut(card).add_child(label);
    world.entity_mut(root).add_child(card);
    (card, label)
}

/// Mounts [`CornerHudState`], the top-left [`CornerHudRoot`] node tree on
/// `ui_cam`, and [`sync_corner_hud_system`].
pub(crate) fn install_corner_hud_ui(app: &mut App, ui_cam: Entity, settings: &PlayerSettings) {
    app.init_resource::<CornerHudState>();
    let font = app.world().resource::<ShellFont>().clone();
    let world = app.world_mut();

    let scale = ui_scale_factor(672.0, settings.graphics.ui_scale_pct);
    let root = world
        .spawn((
            CornerHudRoot,
            UiTargetCamera(ui_cam),
            GlobalZIndex(SHELL_HUD_Z_INDEX),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px((18.0 * scale).round()),
                top: Val::Px((14.0 * scale).round()),
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px((8.0 * scale).round()),
                ..default()
            },
        ))
        .id();

    let (turbo_card, turbo_label) = spawn_badge_card(
        world,
        root,
        BadgeSlot::Turbo,
        "TURBO 2x",
        TEXT_CYAN,
        TEXT_CYAN,
        &font,
    );
    world.entity_mut(turbo_card).insert(CornerHudTurboCard);
    world.entity_mut(turbo_label).insert(CornerHudTurboLabel);

    let (fps_card, fps_label) = spawn_badge_card(
        world,
        root,
        BadgeSlot::Fps,
        "60 FPS · 16.7 ms",
        TEXT_WHITE,
        BORDER_GLASS,
        &font,
    );
    world.entity_mut(fps_card).insert(CornerHudFpsCard);
    world.entity_mut(fps_label).insert(CornerHudFpsLabel);

    let (paused_card, _) = spawn_badge_card(
        world,
        root,
        BadgeSlot::Paused,
        "PAUSED",
        TEXT_GOLD,
        BORDER_FOCUS,
        &font,
    );
    world.entity_mut(paused_card).insert(CornerHudPausedCard);

    let (dev_card, dev_label) = spawn_badge_card(
        world,
        root,
        BadgeSlot::Dev,
        "DEV · AUTO",
        TEXT_CYAN,
        TEXT_CYAN,
        &font,
    );
    world.entity_mut(dev_card).insert(CornerHudDevCard);
    world.entity_mut(dev_label).insert(CornerHudDevLabel);

    app.add_systems(
        Update,
        sync_corner_hud_system.in_set(HostUpdateSet::SyncDisplay),
    );
}

#[derive(SystemParam)]
struct CornerHudInputs<'w, 's> {
    time: Res<'w, Time>,
    font: Res<'w, ShellFont>,
    shell: Res<'w, ShellState>,
    palette: Option<Res<'w, ThemePalette>>,
    keys: Option<Res<'w, ButtonInput<KeyCode>>>,
    gamepads: Query<'w, 's, &'static Gamepad>,
    bindings: Option<Res<'w, InputBindings>>,
    step_control: Option<Res<'w, WindowStepControl>>,
    session: Option<Res<'w, PsivSessionResource>>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
}

type BadgeCardItem<'a> = (
    &'a BadgeSlot,
    &'a mut Node,
    &'a mut BackgroundColor,
    &'a mut BorderColor,
);
type BadgeCardFilter = (Without<CornerHudRoot>, Without<Text>);
type BadgeLabelItem<'a> = (
    &'a BadgeSlot,
    &'a mut Text,
    &'a mut TextFont,
    &'a mut TextColor,
);

#[derive(SystemParam)]
struct CornerHudUiQueries<'w, 's> {
    root_q: Query<'w, 's, &'static mut Node, With<CornerHudRoot>>,
    cards_q: Query<'w, 's, BadgeCardItem<'static>, BadgeCardFilter>,
    labels_q: Query<'w, 's, BadgeLabelItem<'static>, Without<CornerHudRoot>>,
}

fn sync_corner_hud_system(
    inputs: CornerHudInputs<'_, '_>,
    mut hud: ResMut<CornerHudState>,
    mut ui: CornerHudUiQueries<'_, '_>,
) {
    let settings = inputs.shell.settings();
    let gp = &settings.gameplay;
    let visible = !hud.suppressed && inputs.shell.nav().top().is_none();
    let unfocused = inputs.windows.single().is_ok_and(|w| !w.focused);
    let unfocused_paused = psiv_shell::shell_hud::should_pause_for_unfocus(
        unfocused,
        gp.pause_on_unfocus,
        hud.suppressed,
    );

    let at_title = inputs
        .session
        .as_deref()
        .is_none_or(|s| s.session().title().is_some());
    let turbo_held = inputs
        .keys
        .as_deref()
        .zip(inputs.bindings.as_deref())
        .is_some_and(|(keys, b)| b.turbo_held(keys, inputs.gamepads.iter()));
    let turbo_steps = if visible && !unfocused_paused && !at_title {
        inputs.step_control.as_deref().map_or_else(
            || WindowStepControl::from_settings(gp, None).steps_for_tick(false, turbo_held, 0),
            |ctrl| {
                let steps_now = inputs.session.as_deref().map_or(0, |s| s.clock().steps);
                ctrl.steps_for_tick(false, turbo_held, steps_now)
            },
        )
    } else {
        1
    };

    let show_fps = visible && gp.show_fps_hud;
    if show_fps && !hud.fps_enabled {
        hud.fps_tracker.reset_window();
    }
    hud.fps_enabled = show_fps;
    hud.fps_tracker
        .tick_if_enabled(show_fps, inputs.time.delta_secs_f64());

    let snapshot = CornerHudSnapshot::compute(CornerHudInput {
        visible,
        turbo_steps,
        show_turbo_badge: gp.show_turbo_badge,
        show_fps_hud: gp.show_fps_hud,
        fps_text: hud.fps_tracker.text(),
        unfocused_paused,
        dev_enabled: hud.dev_enabled,
        dev_auto_reload: hud.dev_auto_reload,
    });
    hud.last_snapshot = snapshot.clone();

    let any = snapshot.any_visible();
    let viewport_h = inputs
        .windows
        .single()
        .map_or(672.0, |w| w.resolution.size().y);
    let scale = ui_scale_factor(viewport_h, settings.graphics.ui_scale_pct);
    let rescale = any && (scale - hud.last_applied_scale).abs() > 1e-3;

    for mut root_node in &mut ui.root_q {
        root_node.display = if any { Display::Flex } else { Display::None };
        if rescale {
            root_node.left = Val::Px((18.0 * scale).round());
            root_node.top = Val::Px((14.0 * scale).round());
            root_node.column_gap = Val::Px((8.0 * scale).round());
        }
    }
    if !any {
        return;
    }

    let font_sz = scaled_font(12, scale);
    let pad_x = (10.0 * scale).round();
    let pad_y = (4.0 * scale).round();
    let bw = scaled_border_width(1, scale);
    let radius = scaled_radius(6.0, scale);
    let mod_color = |token: &str, fallback: Color| {
        inputs.palette.as_deref().map_or(fallback, |p| {
            p.color(UiTrustZone::Moddable, token, fallback)
        })
    };
    let hud_bg = mod_color("hud.bg", GLASS_SURFACE);
    let hud_border = mod_color("hud.border", BORDER_GLASS);
    let hud_accent = mod_color("hud.accent", TEXT_CYAN);
    let hud_text = mod_color("hud.text", TEXT_WHITE);
    let hud_paused_text = mod_color("hud.paused.text", TEXT_GOLD);
    let hud_paused_border = mod_color("hud.paused.border", BORDER_FOCUS);
    let dev_color = if snapshot.dev_auto_reload {
        hud_accent
    } else {
        hud_paused_text
    };

    for (slot, mut node, mut bg, mut border) in &mut ui.cards_q {
        let show = match slot {
            BadgeSlot::Turbo => snapshot.show_turbo,
            BadgeSlot::Fps => snapshot.show_fps,
            BadgeSlot::Paused => snapshot.show_paused,
            BadgeSlot::Dev => snapshot.show_dev,
        };
        node.display = if show { Display::Flex } else { Display::None };
        bg.0 = hud_bg;
        *border = BorderColor::all(match slot {
            BadgeSlot::Turbo => hud_accent,
            BadgeSlot::Fps => hud_border,
            BadgeSlot::Paused => hud_paused_border,
            BadgeSlot::Dev => dev_color,
        });
        if rescale {
            node.padding = UiRect::axes(Val::Px(pad_x), Val::Px(pad_y));
            node.border = UiRect::all(Val::Px(bw));
            node.border_radius = BorderRadius::all(Val::Px(radius));
        }
    }

    for (slot, mut text, mut text_font, mut text_color) in &mut ui.labels_q {
        if rescale {
            *text_font = inputs.font.text_font(font_sz);
        }
        match slot {
            BadgeSlot::Turbo => {
                text_color.0 = hud_accent;
                if snapshot.show_turbo && text.0 != snapshot.turbo_text {
                    text.0 = snapshot.turbo_text.clone();
                }
            }
            BadgeSlot::Fps => {
                text_color.0 = hud_text;
                if snapshot.show_fps && text.0 != snapshot.fps_text {
                    text.0 = snapshot.fps_text.clone();
                }
            }
            BadgeSlot::Paused => {
                text_color.0 = hud_paused_text;
            }
            BadgeSlot::Dev if snapshot.show_dev => {
                if text.0 != snapshot.dev_text {
                    text.0 = snapshot.dev_text.clone();
                }
                text_color.0 = dev_color;
            }
            BadgeSlot::Dev => {
                text_color.0 = dev_color;
            }
        }
    }

    if rescale {
        hud.last_applied_scale = scale;
    }
}
