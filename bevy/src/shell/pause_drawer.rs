//! Pause / System drawer overlay and Bevy UI camera wiring consuming
//! `psiv_shell::pause_model`.

mod view;

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, CompositingSpace};
use bevy::ecs::system::SystemParam;
use bevy::input::InputSystems;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::ui::{RelativeCursorPosition, UiSystems};
use bevy::window::CursorMoved;
use kit_bevy_host::DisplayOutputTarget;
use psiv_data::settings::PlayerSettings;
use psiv_shell::pause_model::{PauseItem, PauseMenuState, PauseView};

use self::view::{sync_pause_drawer_system, sync_pause_fade_system};
use super::font::ShellFont;
use super::nav::{
    PromptAction, ShellNavStack, ShellOverlay, can_open_pause_from_session,
    gamepad_button_prompt_action,
};
use super::theme::{OverlayBounds, PanelTransition, SCRIM_DRAWER, pause_drawer_scale};
use super::widgets::{drawer_panel_node, scrim_node};
use crate::session_host::{HostUpdateSet, PsivSessionResource};

/// Render order for the shell overlay camera so desktop UI draws above retail planes.
pub const SHELL_UI_CAMERA_ORDER: isize = 10;

/// Isolated render layer assigned to [`ShellUiCamera`] so it does not re-draw world sprites.
pub const SHELL_UI_RENDER_LAYER: usize = 31;

/// Global UI z-index for the Pause / System drawer root.
pub const SHELL_PAUSE_Z_INDEX: i32 = 100;

/// Logical pixel scroll step per discrete D-Pad/key press or line-unit mouse wheel tick
/// in `PauseView::ControlsLegend`, matching `rust/psiv-godot/src/pause_ui.rs`.
pub const LEGEND_SCROLL_STEP_PX: f32 = 36.0;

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

/// Scrollable vertical list container in `PauseView::ControlsLegend`.
#[derive(Component)]
pub struct PauseLegendScroll;

/// Mouse-clickable Back button rendered in `PauseView::ControlsLegend`.
#[derive(Component)]
pub struct PauseBackButton;

/// Description / status notice label inside the Pause drawer card.
#[derive(Component)]
pub struct PauseDescriptionText;

/// Row caption label child inside a [`PauseMenuButton`] or [`PauseConfirmButton`].
#[derive(Component)]
pub struct PauseRowLabel;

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
    legend_scroll_y: f32,
    dirty_layout: bool,
    dirty_focus: bool,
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
            legend_scroll_y: 0.0,
            dirty_layout: true,
            dirty_focus: false,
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
        self.legend_scroll_y = 0.0;
        self.dirty_layout = true;
        self.dirty_focus = false;
    }

    /// Closes the Pause / System drawer while preserving the 2-frame input close grace
    /// and leaving existing UI nodes intact while fading out.
    pub fn close_pause(&mut self, instant: bool) {
        self.nav.close(ShellOverlay::Pause);
        self.transition.set_open(false, instant);
        self.status_notice = None;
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

    /// Vertical scroll offset (logical pixels) for `PauseView::ControlsLegend`.
    #[must_use]
    pub const fn legend_scroll_y(&self) -> f32 {
        self.legend_scroll_y
    }

    /// Current drawer open/close transition state.
    #[must_use]
    pub const fn transition(&self) -> PanelTransition {
        self.transition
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

    /// Current player settings reflected in the shell overlay.
    #[must_use]
    pub const fn settings(&self) -> &PlayerSettings {
        &self.settings
    }

    /// Replaces the active player settings and flags a layout rebuild when scale,
    /// controller glyphs, or input bindings changed.
    pub fn set_settings(&mut self, settings: PlayerSettings) {
        if self.settings == settings {
            return;
        }
        let needs_layout = self.settings.graphics.ui_scale_pct != settings.graphics.ui_scale_pct
            || self.settings.input.controller_glyphs != settings.input.controller_glyphs
            || self.settings.input.bindings != settings.input.bindings;
        self.settings = settings;
        if needs_layout {
            self.dirty_layout = true;
        }
    }
}

/// Installs [`ShellFont`], [`ShellState`], [`ShellUiCamera`], the `PauseDrawerRoot`
/// UI hierarchy, and `PreUpdate`/`Update` shell systems onto `app`.
pub fn install_shell(app: &mut App, settings: PlayerSettings, open_pause_drawer: bool) {
    app.init_resource::<Assets<Font>>();
    if !app.world().contains_resource::<Messages<CursorMoved>>() {
        app.add_message::<CursorMoved>();
    }
    if !app.world().contains_resource::<Messages<MouseWheel>>() {
        app.add_message::<MouseWheel>();
    }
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
                flex_shrink: 1.0,
                min_height: Val::Px(0.0),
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

    app.add_systems(
        PreUpdate,
        shell_input_system
            .after(InputSystems)
            .after(UiSystems::Focus),
    );
    app.add_systems(
        Update,
        (sync_pause_drawer_system, sync_pause_fade_system)
            .chain()
            .in_set(HostUpdateSet::SyncDisplay),
    );
}

#[derive(SystemParam)]
struct PauseInput<'w, 's> {
    keys: Res<'w, ButtonInput<KeyCode>>,
    mouse: Option<Res<'w, ButtonInput<MouseButton>>>,
    cursor_moved: MessageReader<'w, 's, CursorMoved>,
    mouse_wheel: MessageReader<'w, 's, MouseWheel>,
    gamepads: Query<'w, 's, &'static Gamepad>,
    menu_buttons: Query<'w, 's, (&'static PauseMenuButton, &'static RelativeCursorPosition)>,
    confirm_buttons: Query<'w, 's, (&'static PauseConfirmButton, &'static RelativeCursorPosition)>,
    back_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<PauseBackButton>>,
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
            shell.dirty_focus = true;
        }
        PauseItem::Mods => {
            shell.status_notice =
                Some("Mods manager UI unlocks in a later Bevy shell milestone.".to_owned());
            shell.dirty_focus = true;
        }
        PauseItem::ControlsLegend => {
            shell.pause.enter_legend();
            shell.legend_scroll_y = 0.0;
            shell.status_notice = None;
            shell.dirty_layout = true;
        }
        PauseItem::Screenshot => {
            shell.status_notice =
                Some("F12 screenshots unlock in a later Bevy shell milestone.".to_owned());
            shell.dirty_focus = true;
        }
        PauseItem::ReturnToTitle => {
            shell.pause.enter_confirm_title();
            shell.status_notice = None;
            shell.dirty_layout = true;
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
        shell.dirty_layout = true;
    } else {
        if let Some(session) = session {
            session.return_to_title();
        }
        shell.close_pause(instant);
    }
}

fn handle_open_pause_input(
    input: &mut PauseInput<'_, '_>,
    shell: &mut ShellState,
    session: Option<&mut PsivSessionResource>,
) {
    let instant = shell.settings.graphics.reduce_flashes;
    let glyphs = shell.settings.input.controller_glyphs;

    let pointer_moved = input.cursor_moved.read().count() > 0;
    let wheel_scroll_y: f32 = input
        .mouse_wheel
        .read()
        .map(|ev| match ev.unit {
            MouseScrollUnit::Line => -ev.y * LEGEND_SCROLL_STEP_PX,
            MouseScrollUnit::Pixel => -ev.y,
        })
        .sum();

    let mut confirm = input.keys.just_pressed(KeyCode::Enter)
        || input.keys.just_pressed(KeyCode::NumpadEnter)
        || input.keys.just_pressed(KeyCode::Space)
        || input.keys.just_pressed(KeyCode::KeyZ);
    let mut cancel = input.keys.just_pressed(KeyCode::Escape)
        || input.keys.just_pressed(KeyCode::KeyX)
        || input.keys.just_pressed(KeyCode::F10)
        || input.keys.just_pressed(KeyCode::Pause);

    for gp in &input.gamepads {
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
            shell.dirty_layout = true;
        }
        return;
    }

    let left_clicked = input
        .mouse
        .as_deref()
        .is_some_and(|m| m.just_pressed(MouseButton::Left));
    match shell.pause.view {
        PauseView::Menu => {
            for (btn, cursor) in &input.menu_buttons {
                if cursor.cursor_over() {
                    if pointer_moved && shell.pause.selected != btn.0 {
                        shell.pause.set_selected(btn.0);
                        shell.status_notice = None;
                        shell.dirty_focus = true;
                    }
                    if left_clicked {
                        shell.pause.set_selected(btn.0);
                        shell.dirty_focus = true;
                        let item = shell.pause.selected_item();
                        activate_pause_item(shell, item);
                        return;
                    }
                }
            }
            let delta = move_delta(&input.keys, &input.gamepads);
            if shell.pause.move_selection(delta) {
                shell.status_notice = None;
                shell.dirty_focus = true;
            }
            if confirm {
                let item = shell.pause.selected_item();
                activate_pause_item(shell, item);
            }
        }
        PauseView::ControlsLegend => {
            if left_clicked && input.back_buttons.iter().any(|c| c.cursor_over()) {
                shell.pause.back_to_menu();
                shell.status_notice = None;
                shell.dirty_layout = true;
                return;
            }
            let delta = move_delta(&input.keys, &input.gamepads);
            let scroll_delta = (delta as f32 * LEGEND_SCROLL_STEP_PX) + wheel_scroll_y;
            if scroll_delta.abs() > f32::EPSILON {
                shell.legend_scroll_y = (shell.legend_scroll_y + scroll_delta).max(0.0);
            }
            if confirm {
                shell.pause.back_to_menu();
                shell.status_notice = None;
                shell.dirty_layout = true;
            }
        }
        PauseView::ConfirmReturnToTitle => {
            for (btn, cursor) in &input.confirm_buttons {
                if cursor.cursor_over() {
                    if pointer_moved && shell.pause.confirm_selected != btn.0 {
                        shell.pause.confirm_selected = btn.0.min(1);
                        shell.dirty_focus = true;
                    }
                    if left_clicked {
                        shell.pause.confirm_selected = btn.0.min(1);
                        activate_confirm_choice(shell, btn.0.min(1), session);
                        return;
                    }
                }
            }
            let delta = move_delta(&input.keys, &input.gamepads);
            let moved = if delta != 0 {
                shell.pause.move_selection(delta)
            } else if horizontal_moved(&input.keys, &input.gamepads) {
                shell.pause.move_selection(1)
            } else {
                false
            };
            if moved {
                shell.dirty_focus = true;
            }
            if confirm {
                let choice = shell.pause.confirm_selected;
                activate_confirm_choice(shell, choice, session);
            }
        }
    }
}

fn shell_input_system(
    mut input: PauseInput<'_, '_>,
    mut shell: ResMut<ShellState>,
    mut session: Option<ResMut<PsivSessionResource>>,
) {
    if shell.nav.top() == Some(ShellOverlay::Pause) {
        shell.close_grace_frames = 2;
        handle_open_pause_input(&mut input, &mut shell, session.as_deref_mut());
        return;
    }

    // Drain pointer/wheel readers while Pause is inactive so buffered movement
    // does not replay on the opening frame.
    input.cursor_moved.clear();
    input.mouse_wheel.clear();

    if shell.nav.any_open() {
        shell.close_grace_frames = 2;
        return;
    }

    if shell.close_grace_frames > 0 {
        shell.close_grace_frames -= 1;
        return;
    }

    let (trigger, esc_down) = pause_trigger_just_pressed(&input.keys, &input.gamepads);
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
