//! Pause / System drawer overlay and Bevy UI camera wiring consuming
//! `psiv_shell::pause_model`.

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, CompositingSpace};
use bevy::ecs::system::SystemParam;
use bevy::input::InputSystems;
use bevy::prelude::*;
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::ui::RelativeCursorPosition;
use bevy::window::PrimaryWindow;
use kit_bevy_host::DisplayOutputTarget;
use psiv_data::settings::PlayerSettings;
use psiv_shell::pause_model::{PauseItem, PauseMenuState, PauseView, format_controls_legend};

use super::font::ShellFont;
use super::nav::{
    PromptAction, ShellNavStack, ShellOverlay, can_open_pause_from_session,
    gamepad_button_prompt_action,
};
use super::theme::{
    BORDER_FOCUS, BORDER_GLASS, GLASS_DRAWER_BG, GLASS_SURFACE, OverlayBounds, PanelTransition,
    SCRIM_DRAWER, TEXT_CYAN, TEXT_ERROR, TEXT_GOLD, TEXT_WHITE, pause_drawer_scale,
    scaled_border_width, scaled_font, scaled_radius,
};
use super::widgets::{
    description_box_node, divider_node, drawer_panel_node, menu_row_style, scrim_node,
    spawn_prompt_footer, text_bundle,
};
use crate::session_host::{HostUpdateSet, PsivSessionResource};

/// Render order for the shell overlay camera so desktop UI draws above retail planes.
pub const SHELL_UI_CAMERA_ORDER: isize = 10;

/// Isolated render layer assigned to [`ShellUiCamera`] so it does not re-draw world sprites.
pub const SHELL_UI_RENDER_LAYER: usize = 31;

/// Global UI z-index for the Pause / System drawer root.
pub const SHELL_PAUSE_Z_INDEX: i32 = 100;

/// Dedicated overlay camera rendering desktop shell UI above `LivePlanesCamera`.
#[derive(Component)]
pub struct ShellUiCamera;

/// Root scrim container for the Pause / System drawer.
#[derive(Component)]
pub struct PauseDrawerRoot;

/// Slide-in left glass drawer container for Pause UI content.
#[derive(Component)]
pub struct PauseDrawerPanel;

/// Rebuildable body container holding menu buttons, legend rows, or title confirm prompt.
#[derive(Component)]
pub struct PauseDrawerBody;

/// Rebuildable footer container holding controller/keyboard prompt badges.
#[derive(Component)]
pub struct PauseDrawerFooter;

/// Interactive Pause menu row marker storing the index in `PauseMenuState::items()`.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseMenuButton(pub usize);

/// Interactive Return-to-Title confirmation row marker (`0 = Keep Playing`, `1 = Return to Title`).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseConfirmButton(pub usize);

/// Authoritative Bevy shell overlay state and Pause drawer controller.
#[derive(Resource, Debug, Clone)]
pub struct ShellState {
    nav: ShellNavStack,
    pause: PauseMenuState,
    transition: PanelTransition,
    settings: PlayerSettings,
    close_grace_frames: u8,
    status_notice: Option<String>,
    pending_quit: bool,
    drawer_rendered_frames: u64,
    dirty: bool,
    last_viewport: Vec2,
}

impl ShellState {
    /// Creates an initially closed shell state configured with `settings`.
    #[must_use]
    pub fn new(settings: PlayerSettings) -> Self {
        Self {
            nav: ShellNavStack::new(),
            pause: PauseMenuState::new(),
            transition: PanelTransition::new_closed(),
            settings,
            close_grace_frames: 0,
            status_notice: None,
            pending_quit: false,
            drawer_rendered_frames: 0,
            dirty: true,
            last_viewport: Vec2::ZERO,
        }
    }

    /// Opens the Pause / System drawer and pauses simulation stepping.
    pub fn open_pause(&mut self, on_title: bool, instant: bool) {
        self.nav.push(ShellOverlay::Pause);
        self.pause.open(on_title);
        self.transition.set_open(true, instant);
        self.close_grace_frames = 2;
        self.status_notice = None;
        self.dirty = true;
    }

    /// Closes the Pause / System drawer while preserving the 2-frame input close grace.
    pub fn close_pause(&mut self, instant: bool) {
        self.nav.close(ShellOverlay::Pause);
        self.transition.set_open(false, instant);
        self.status_notice = None;
        self.dirty = true;
    }

    /// Returns `true` when any shell overlay is open or inside its post-close grace window.
    #[must_use]
    pub fn blocks_gameplay(&self) -> bool {
        self.nav.blocks_gameplay() || self.close_grace_frames > 0
    }

    /// Returns `true` while the Pause / System drawer is logically open.
    #[must_use]
    pub fn pause_drawer_open(&self) -> bool {
        self.nav.is_open(ShellOverlay::Pause)
    }

    /// Returns `true` while the Pause / System drawer remains visible (open or fading out).
    #[must_use]
    pub fn pause_drawer_visible(&self) -> bool {
        self.transition.is_visible()
    }

    /// Consumes and returns any pending Quit-to-Desktop request from the Pause menu.
    pub fn take_pending_quit(&mut self) -> bool {
        std::mem::take(&mut self.pending_quit)
    }

    /// Records one presented frame while the Pause drawer is visible.
    pub fn record_drawer_frame(&mut self) {
        self.drawer_rendered_frames = self.drawer_rendered_frames.saturating_add(1);
    }

    /// Total presented frames rendered while the Pause drawer was visible.
    #[must_use]
    pub const fn drawer_rendered_frames(&self) -> u64 {
        self.drawer_rendered_frames
    }

    /// Active overlay navigation stack.
    #[must_use]
    pub const fn nav(&self) -> &ShellNavStack {
        &self.nav
    }

    /// Pure Pause menu selection and sub-view model.
    #[must_use]
    pub const fn pause_state(&self) -> &PauseMenuState {
        &self.pause
    }

    /// Informational status note shown in the drawer footer card when an item
    /// awaits a later shell milestone (`Options`, `Mods`, `Screenshot`).
    #[must_use]
    pub fn status_notice(&self) -> Option<&str> {
        self.status_notice.as_deref()
    }
}

type DrawerNodeItem<'a> = (&'a mut Node, &'a mut BackgroundColor);
type PanelNodeFilter = (With<PauseDrawerPanel>, Without<PauseDrawerRoot>);

/// Bundled queries used by [`sync_pause_drawer_system`].
#[derive(SystemParam)]
struct PauseDrawerUi<'w, 's> {
    root_q: Query<'w, 's, DrawerNodeItem<'static>, With<PauseDrawerRoot>>,
    panel_q: Query<'w, 's, DrawerNodeItem<'static>, PanelNodeFilter>,
    body_q: Query<'w, 's, (Entity, Option<&'static Children>), With<PauseDrawerBody>>,
    footer_q: Query<'w, 's, (Entity, Option<&'static Children>), With<PauseDrawerFooter>>,
}

/// Installs [`ShellFont`], [`ShellState`], [`ShellUiCamera`], the `PauseDrawerRoot`
/// UI hierarchy, and `PreUpdate`/`Update` shell systems onto `app`.
pub fn install_shell(app: &mut App, settings: PlayerSettings, open_pause_drawer: bool) {
    app.init_resource::<Assets<Font>>();
    let font = {
        let mut fonts = app.world_mut().resource_mut::<Assets<Font>>();
        ShellFont::load(&mut fonts)
    };
    app.insert_resource(font);

    let on_title = app
        .world()
        .get_resource::<PsivSessionResource>()
        .is_some_and(|s| s.session().title().is_some());
    let mut state = ShellState::new(settings);
    if open_pause_drawer {
        state.open_pause(on_title, true);
    }
    let bounds = OverlayBounds::for_viewport(Vec2::new(960.0, 672.0), true);
    let scale = pause_drawer_scale(
        Vec2::new(960.0, 672.0),
        state.settings.graphics.ui_scale_pct,
    );
    app.insert_resource(state);

    let output_target = app.world().get_resource::<DisplayOutputTarget>().cloned();
    let world = app.world_mut();
    let mut cam_entity = world.spawn((
        ShellUiCamera,
        Camera2d,
        CompositingSpace::Srgb,
        Camera {
            order: SHELL_UI_CAMERA_ORDER,
            clear_color: ClearColorConfig::None,
            ..default()
        },
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        IsDefaultUiCamera,
        RenderLayers::layer(SHELL_UI_RENDER_LAYER),
    ));
    if let Some(target) = output_target.as_ref() {
        cam_entity.insert(target.render_target());
    }
    let ui_cam = cam_entity.id();

    let root_bundle = (
        PauseDrawerRoot,
        UiTargetCamera(ui_cam),
        scrim_node(SCRIM_DRAWER, SHELL_PAUSE_Z_INDEX),
    );
    let root_id = world.spawn(root_bundle).id();
    if let Some(mut node) = world.entity_mut(root_id).get_mut::<Node>() {
        node.display = if open_pause_drawer {
            Display::Flex
        } else {
            Display::None
        };
    }

    let panel_id = world
        .spawn((PauseDrawerPanel, drawer_panel_node(bounds, scale)))
        .id();
    let body_id = world
        .spawn((
            PauseDrawerBody,
            Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px((10.0 * scale).round()),
                ..default()
            },
        ))
        .id();
    let footer_id = world
        .spawn((
            PauseDrawerFooter,
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::top(Val::Px((6.0 * scale).round())),
                ..default()
            },
        ))
        .id();
    world
        .entity_mut(panel_id)
        .add_children(&[body_id, footer_id]);
    world.entity_mut(root_id).add_child(panel_id);

    app.add_systems(PreUpdate, shell_input_system.after(InputSystems));
    app.add_systems(
        Update,
        sync_pause_drawer_system.in_set(HostUpdateSet::SyncDisplay),
    );
}

fn pause_trigger_just_pressed(
    keys: &ButtonInput<KeyCode>,
    gamepads: &Query<&Gamepad>,
) -> (bool, bool) {
    let esc = keys.just_pressed(KeyCode::Escape);
    let f10 = keys.just_pressed(KeyCode::F10) || keys.just_pressed(KeyCode::Pause);
    let pad = gamepads
        .iter()
        .any(|gp| gp.just_pressed(GamepadButton::Mode));
    (esc || f10 || pad, esc)
}

fn move_delta(keys: &ButtonInput<KeyCode>, gamepads: &Query<&Gamepad>) -> i32 {
    let up = keys.just_pressed(KeyCode::ArrowUp)
        || keys.just_pressed(KeyCode::KeyW)
        || gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadUp));
    let down = keys.just_pressed(KeyCode::ArrowDown)
        || keys.just_pressed(KeyCode::KeyS)
        || gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadDown));
    if up && !down {
        -1
    } else if down && !up {
        1
    } else {
        0
    }
}

fn horizontal_moved(keys: &ButtonInput<KeyCode>, gamepads: &Query<&Gamepad>) -> bool {
    keys.just_pressed(KeyCode::ArrowLeft)
        || keys.just_pressed(KeyCode::KeyA)
        || keys.just_pressed(KeyCode::ArrowRight)
        || keys.just_pressed(KeyCode::KeyD)
        || gamepads.iter().any(|gp| {
            gp.just_pressed(GamepadButton::DPadLeft) || gp.just_pressed(GamepadButton::DPadRight)
        })
}

fn activate_pause_item(shell: &mut ShellState, item: PauseItem) {
    let instant = shell.settings.graphics.reduce_flashes;
    match item {
        PauseItem::Resume => shell.close_pause(instant),
        PauseItem::Options => {
            shell.status_notice =
                Some("Options screen unlocks in a later Bevy shell milestone.".to_owned());
            shell.dirty = true;
        }
        PauseItem::Mods => {
            shell.status_notice =
                Some("Mods manager UI unlocks in a later Bevy shell milestone.".to_owned());
            shell.dirty = true;
        }
        PauseItem::ControlsLegend => {
            shell.pause.enter_legend();
            shell.status_notice = None;
            shell.dirty = true;
        }
        PauseItem::Screenshot => {
            shell.status_notice =
                Some("F12 screenshots unlock in a later Bevy shell milestone.".to_owned());
            shell.dirty = true;
        }
        PauseItem::ReturnToTitle => {
            shell.pause.enter_confirm_title();
            shell.status_notice = None;
            shell.dirty = true;
        }
        PauseItem::Quit => {
            shell.pending_quit = true;
        }
    }
}

fn activate_confirm_choice(
    shell: &mut ShellState,
    choice: usize,
    session: Option<&mut PsivSessionResource>,
) {
    let instant = shell.settings.graphics.reduce_flashes;
    if choice == 0 {
        shell.pause.back_to_menu();
        shell.status_notice = None;
        shell.dirty = true;
    } else {
        if let Some(session) = session {
            session.return_to_title();
        }
        shell.close_pause(instant);
    }
}

fn handle_open_pause_input(
    keys: &ButtonInput<KeyCode>,
    mouse: Option<&ButtonInput<MouseButton>>,
    gamepads: &Query<&Gamepad>,
    menu_buttons: &Query<(&PauseMenuButton, Ref<RelativeCursorPosition>)>,
    confirm_buttons: &Query<(&PauseConfirmButton, Ref<RelativeCursorPosition>)>,
    shell: &mut ShellState,
    session: Option<&mut PsivSessionResource>,
) {
    let instant = shell.settings.graphics.reduce_flashes;
    let glyphs = shell.settings.input.controller_glyphs;

    let mut confirm = keys.just_pressed(KeyCode::Enter)
        || keys.just_pressed(KeyCode::Space)
        || keys.just_pressed(KeyCode::KeyZ);
    let mut cancel = keys.just_pressed(KeyCode::Escape)
        || keys.just_pressed(KeyCode::KeyX)
        || keys.just_pressed(KeyCode::F10)
        || keys.just_pressed(KeyCode::Pause);

    for gp in gamepads {
        if gp.just_pressed(GamepadButton::Mode) {
            cancel = true;
        }
        for btn in [
            GamepadButton::South,
            GamepadButton::East,
            GamepadButton::North,
            GamepadButton::West,
        ] {
            if gp.just_pressed(btn) {
                match gamepad_button_prompt_action(glyphs, btn) {
                    Some(PromptAction::Confirm) => confirm = true,
                    Some(PromptAction::Cancel) => cancel = true,
                    _ => {}
                }
            }
        }
    }

    if cancel {
        if shell.pause.view == PauseView::Menu {
            shell.close_pause(instant);
        } else {
            shell.pause.back_to_menu();
            shell.status_notice = None;
            shell.dirty = true;
        }
        return;
    }

    let left_clicked = mouse.is_some_and(|m| m.just_pressed(MouseButton::Left));
    match shell.pause.view {
        PauseView::Menu => {
            for (btn, cursor) in menu_buttons {
                if cursor.cursor_over() {
                    if cursor.is_changed() && shell.pause.selected != btn.0 {
                        shell.pause.set_selected(btn.0);
                        shell.status_notice = None;
                        shell.dirty = true;
                    }
                    if left_clicked {
                        shell.pause.set_selected(btn.0);
                        let item = shell.pause.selected_item();
                        activate_pause_item(shell, item);
                        return;
                    }
                }
            }
            let delta = move_delta(keys, gamepads);
            if shell.pause.move_selection(delta) {
                shell.status_notice = None;
                shell.dirty = true;
            }
            if confirm {
                let item = shell.pause.selected_item();
                activate_pause_item(shell, item);
            }
        }
        PauseView::ControlsLegend => {
            if confirm {
                shell.pause.back_to_menu();
                shell.status_notice = None;
                shell.dirty = true;
            }
        }
        PauseView::ConfirmReturnToTitle => {
            for (btn, cursor) in confirm_buttons {
                if cursor.cursor_over() {
                    if cursor.is_changed() && shell.pause.confirm_selected != btn.0 {
                        shell.pause.confirm_selected = btn.0.min(1);
                        shell.dirty = true;
                    }
                    if left_clicked {
                        shell.pause.confirm_selected = btn.0.min(1);
                        activate_confirm_choice(shell, btn.0.min(1), session);
                        return;
                    }
                }
            }
            let delta = move_delta(keys, gamepads);
            let moved = if delta != 0 {
                shell.pause.move_selection(delta)
            } else if horizontal_moved(keys, gamepads) {
                shell.pause.move_selection(1)
            } else {
                false
            };
            if moved {
                shell.dirty = true;
            }
            if confirm {
                let choice = shell.pause.confirm_selected;
                activate_confirm_choice(shell, choice, session);
            }
        }
    }
}

fn shell_input_system(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    gamepads: Query<&Gamepad>,
    menu_buttons: Query<(&PauseMenuButton, Ref<RelativeCursorPosition>)>,
    confirm_buttons: Query<(&PauseConfirmButton, Ref<RelativeCursorPosition>)>,
    mut shell: ResMut<ShellState>,
    mut session: Option<ResMut<PsivSessionResource>>,
) {
    if shell.nav.top() == Some(ShellOverlay::Pause) {
        shell.close_grace_frames = 2;
        handle_open_pause_input(
            &keys,
            mouse.as_deref(),
            &gamepads,
            &menu_buttons,
            &confirm_buttons,
            &mut shell,
            session.as_deref_mut(),
        );
        return;
    }

    if shell.close_grace_frames > 0 {
        shell.close_grace_frames -= 1;
        return;
    }

    let (trigger, esc_down) = pause_trigger_just_pressed(&keys, &gamepads);
    if !trigger {
        return;
    }

    let allowed = !esc_down || session.as_deref().is_some_and(can_open_pause_from_session);
    if allowed {
        let on_title = session
            .as_deref()
            .is_some_and(|s| s.session().title().is_some());
        let instant = shell.settings.graphics.reduce_flashes;
        shell.open_pause(on_title, instant);
    }
}

fn despawn_existing_children(commands: &mut Commands, children: Option<&Children>) {
    if let Some(children) = children {
        for child in children.iter() {
            commands.entity(child).despawn();
        }
    }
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
                        col.spawn((
                            PauseMenuButton(idx),
                            RelativeCursorPosition::default(),
                            node,
                            bg,
                            border,
                        ))
                        .with_child(text_bundle(
                            item.label(),
                            font,
                            scaled_font(15, scale),
                            fg,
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
                .spawn(Node {
                    width: Val::Percent(100.0),
                    flex_grow: 1.0,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px((6.0 * scale).round()),
                    overflow: Overflow::clip_y(),
                    ..default()
                })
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
                        ))
                        .with_children(|row| {
                            row.spawn(text_bundle(action, font, font_sz, TEXT_WHITE));
                            row.spawn(text_bundle(binding, font, font_sz, TEXT_CYAN));
                        });
                    }
                });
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
                        col.spawn((
                            PauseConfirmButton(idx),
                            RelativeCursorPosition::default(),
                            node,
                            bg,
                            border,
                        ))
                        .with_child(text_bundle(label, font, scaled_font(15, scale), fg));
                    }
                });
        }
    }

    let note_color = if shell.status_notice.is_some() {
        TEXT_GOLD
    } else {
        TEXT_WHITE
    };
    let desc = shell
        .status_notice
        .as_deref()
        .unwrap_or_else(|| match shell.pause.view {
            PauseView::Menu => shell.pause.selected_item().description(),
            PauseView::ControlsLegend => {
                "Active key and controller mappings (Esc / Cancel returns)."
            }
            PauseView::ConfirmReturnToTitle => {
                "Confirm returning to Title Screen or Cancel to keep playing."
            }
        });
    parent
        .spawn(description_box_node(scale))
        .with_child(text_bundle(desc, font, scaled_font(12, scale), note_color));
}

fn sync_pause_drawer_system(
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
        shell.dirty = true;
    }

    let bounds = OverlayBounds::for_viewport(viewport, true);
    let scale = pause_drawer_scale(viewport, shell.settings.graphics.ui_scale_pct);
    let bw = scaled_border_width(1, scale);
    let slide_x = -shell.transition.slide_offset_px();
    for (mut panel_node, mut panel_bg) in &mut ui.panel_q {
        panel_node.left = Val::Px(slide_x);
        panel_node.width = Val::Px(bounds.panel_rect.width);
        panel_node.row_gap = Val::Px((10.0 * scale).round());
        panel_node.padding = UiRect::axes(
            Val::Px((18.0 * scale).round()),
            Val::Px((16.0 * scale).round()),
        );
        panel_node.border = UiRect::right(Val::Px(bw));
        panel_bg.0 = GLASS_DRAWER_BG.with_alpha(GLASS_DRAWER_BG.alpha() * alpha);
    }

    if !shell.dirty {
        return;
    }

    if let Ok((body_entity, body_children)) = ui.body_q.single() {
        despawn_existing_children(&mut commands, body_children);
        commands
            .entity(body_entity)
            .with_children(|parent| rebuild_pause_body(parent, &shell, &font, scale));
    }

    if let Ok((footer_entity, footer_children)) = ui.footer_q.single() {
        despawn_existing_children(&mut commands, footer_children);
        let hints = match shell.pause.view {
            PauseView::Menu => [
                (PromptAction::Navigate, "Move"),
                (PromptAction::Confirm, "Select"),
                (PromptAction::Cancel, "Resume"),
            ],
            PauseView::ControlsLegend | PauseView::ConfirmReturnToTitle => [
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

    shell.dirty = false;
}
