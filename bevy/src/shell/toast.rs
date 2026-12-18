//! Non-blocking top-right Slate-Indigo Glass notification toast overlay backed
//! by [`psiv_shell::toast`].

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use psiv_data::settings::PlayerSettings;

pub use psiv_shell::toast::{
    MAX_STACKED_TOASTS, TOAST_FADE_SECS, TOAST_HOLD_SECS, ToastEntry, ToastQueue, ToastTick,
    ToastTone,
};

use super::font::ShellFont;
use super::theme::{
    GLASS_PANEL_BG, TEXT_CYAN, TEXT_GOLD, TEXT_GREEN, TEXT_MUTED, scaled_border_width, scaled_font,
    scaled_radius, ui_scale_factor,
};
use super::widgets::{FadeTargetItem, ShellFadeColor, apply_subtree_fade, despawn_children};
use crate::session_host::HostUpdateSet;

/// Global UI z-index keeping corner toasts above every shell overlay.
pub const SHELL_TOAST_Z_INDEX: i32 = 500;

/// Full-viewport overlay root hosting stacked corner notifications.
#[derive(Component)]
pub struct ToastOverlayRoot;

/// Vertical column anchoring toast cards cleanly in the top-right corner.
#[derive(Component)]
pub struct ToastStack;

/// Individual rendered toast card carrying its active queue index.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToastCard(pub usize);

/// Always-mounted desktop toast queue and fade/scale tracker.
#[derive(Resource, Debug, Clone)]
pub struct ToastState {
    queue: ToastQueue,
    suppressed: bool,
    dirty: bool,
    ui_scale_pct: u8,
    last_viewport_h: f32,
}

impl Default for ToastState {
    fn default() -> Self {
        Self::new(100)
    }
}

impl ToastState {
    /// Creates an empty toast state initialized with `ui_scale_pct`.
    #[must_use]
    pub fn new(ui_scale_pct: u8) -> Self {
        Self {
            queue: ToastQueue::default(),
            suppressed: false,
            dirty: false,
            ui_scale_pct,
            last_viewport_h: 800.0,
        }
    }

    /// Queues a top-right notification unless suppressed by verification neutrality.
    pub fn push(&mut self, tone: ToastTone, title: &str, detail: &str) {
        if self.suppressed {
            return;
        }
        self.queue.push(tone, title, detail);
        self.dirty = true;
    }

    /// Suppresses or restores toast rendering, clearing queued items when suppressed.
    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
        if suppressed && !self.queue.is_empty() {
            self.queue.clear();
            self.dirty = true;
        }
    }

    /// Updates UI scale percentage (`100` / `125` / `150`), rebuilding visible cards.
    pub fn set_ui_scale_pct(&mut self, ui_scale_pct: u8) {
        if self.ui_scale_pct != ui_scale_pct {
            self.ui_scale_pct = ui_scale_pct;
            if !self.queue.is_empty() {
                self.dirty = true;
            }
        }
    }

    /// Clears all active toast notifications immediately.
    pub fn clear(&mut self) {
        if !self.queue.is_empty() {
            self.queue.clear();
            self.dirty = true;
        }
    }

    #[must_use]
    pub const fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    #[must_use]
    pub fn entries(&self) -> &[ToastEntry] {
        self.queue.entries()
    }
}

#[must_use]
fn tone_accent(tone: ToastTone) -> Color {
    match tone {
        ToastTone::Info => TEXT_CYAN,
        ToastTone::Success => TEXT_GREEN,
        ToastTone::Warning => TEXT_GOLD,
    }
}

/// Mounts [`ToastState`], the top-right [`ToastOverlayRoot`] tree on `ui_cam`,
/// and the per-frame toast tick/fade system.
pub(crate) fn install_toast_ui(app: &mut App, ui_cam: Entity, settings: &PlayerSettings) {
    app.insert_resource(ToastState::new(settings.graphics.ui_scale_pct));
    let world = app.world_mut();
    let root = world
        .spawn((
            ToastOverlayRoot,
            UiTargetCamera(ui_cam),
            GlobalZIndex(SHELL_TOAST_Z_INDEX),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexEnd,
                justify_content: JustifyContent::FlexStart,
                padding: UiRect::all(Val::Px(16.0)),
                ..default()
            },
        ))
        .id();
    let stack = world
        .spawn((
            ToastStack,
            Node {
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexEnd,
                row_gap: Val::Px(8.0),
                ..default()
            },
        ))
        .id();
    world.entity_mut(root).add_child(stack);

    app.add_systems(Update, sync_toast_system.in_set(HostUpdateSet::SyncDisplay));
}

type ToastStackItem<'a> = (Entity, &'a mut Node, Option<&'a Children>);
type ToastStackFilter = (With<ToastStack>, Without<ToastOverlayRoot>);
type ToastCardFilter = (Without<ToastOverlayRoot>, Without<ToastStack>);

#[derive(SystemParam)]
struct ToastUiQueries<'w, 's> {
    root_q: Query<'w, 's, &'static mut Node, With<ToastOverlayRoot>>,
    stack_q: Query<'w, 's, ToastStackItem<'static>, ToastStackFilter>,
    cards_q: Query<'w, 's, (Entity, &'static ToastCard), ToastCardFilter>,
    children_q: Query<'w, 's, &'static Children>,
    fade_q: Query<'w, 's, FadeTargetItem<'static>>,
}

fn spawn_toast_cards(
    commands: &mut Commands,
    stack_entity: Entity,
    stack_children: Option<&Children>,
    toast: &ToastState,
    viewport: Vec2,
    font: &ShellFont,
) {
    despawn_children(commands, stack_children);
    if toast.suppressed || toast.queue.is_empty() {
        return;
    }
    let scale = ui_scale_factor(viewport.y, toast.ui_scale_pct);
    let max_card_w = (viewport.x - 32.0 * scale).max(200.0);
    let card_w = (280.0 * scale).round().min(max_card_w);
    let radius = scaled_radius(8.0, scale);
    let border_w = scaled_border_width(1, scale);
    let pad_x = (14.0 * scale).round();
    let pad_y = (9.0 * scale).round();
    let title_font = scaled_font(14, scale);
    let detail_font = scaled_font(12, scale);
    let inner_gap = (2.0 * scale).round().max(1.0);

    for (idx, entry) in toast.queue.entries().iter().enumerate() {
        let accent = tone_accent(entry.tone);
        let border = accent.with_alpha(0.85);
        let alpha = entry.alpha();
        let bg_now = GLASS_PANEL_BG.with_alpha(GLASS_PANEL_BG.alpha() * alpha);
        let border_now = border.with_alpha(border.alpha() * alpha);

        let card = commands
            .spawn((
                ToastCard(idx),
                Node {
                    width: Val::Px(card_w),
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(inner_gap),
                    padding: UiRect::axes(Val::Px(pad_x), Val::Px(pad_y)),
                    border: UiRect::all(Val::Px(border_w)),
                    border_radius: BorderRadius::all(Val::Px(radius)),
                    ..default()
                },
                BackgroundColor(bg_now),
                BorderColor::all(border_now),
                ShellFadeColor::surface(GLASS_PANEL_BG, border),
            ))
            .id();

        let title = commands
            .spawn((
                Text::new(&entry.title),
                font.text_font(title_font),
                TextColor(accent.with_alpha(alpha)),
                ShellFadeColor::text(accent),
            ))
            .id();
        commands.entity(card).add_child(title);

        if !entry.detail.is_empty() {
            let detail = commands
                .spawn((
                    Text::new(&entry.detail),
                    font.text_font(detail_font),
                    TextColor(TEXT_MUTED.with_alpha(alpha)),
                    ShellFadeColor::text(TEXT_MUTED),
                ))
                .id();
            commands.entity(card).add_child(detail);
        }
        commands.entity(stack_entity).add_child(card);
    }
}

fn sync_toast_system(
    mut commands: Commands,
    time: Res<Time>,
    font: Res<ShellFont>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut toast: ResMut<ToastState>,
    mut ui: ToastUiQueries<'_, '_>,
) {
    let tick = toast.queue.tick_detailed(time.delta_secs());
    let viewport = windows
        .single()
        .map_or(Vec2::new(960.0, 672.0), |w| w.resolution.size());
    if !toast.queue.is_empty() && (viewport.y - toast.last_viewport_h).abs() > 0.5 {
        toast.dirty = true;
    }
    toast.last_viewport_h = viewport.y;

    let visible = !toast.suppressed && !toast.queue.is_empty();
    let scale = ui_scale_factor(viewport.y, toast.ui_scale_pct);
    let pad = (16.0 * scale).round().clamp(10.0, 48.0);
    for mut root_node in &mut ui.root_q {
        root_node.display = if visible {
            Display::Flex
        } else {
            Display::None
        };
        root_node.padding = UiRect::all(Val::Px(pad));
    }

    let card_count = ui.cards_q.iter().count();
    let needs_rebuild = toast.dirty
        || tick == ToastTick::MembershipChanged
        || (visible && card_count != toast.queue.len());
    if needs_rebuild {
        toast.dirty = false;
        let sep = (8.0 * scale).round().max(4.0);
        for (stack_entity, mut stack_node, children) in &mut ui.stack_q {
            stack_node.row_gap = Val::Px(sep);
            spawn_toast_cards(
                &mut commands,
                stack_entity,
                children,
                &toast,
                viewport,
                &font,
            );
        }
        return;
    }

    if tick == ToastTick::FadeOnly {
        let entries = toast.queue.entries();
        for (entity, card) in &ui.cards_q {
            if let Some(entry) = entries.get(card.0) {
                apply_subtree_fade(entity, entry.alpha(), &ui.children_q, &mut ui.fade_q);
            }
        }
    }
}
