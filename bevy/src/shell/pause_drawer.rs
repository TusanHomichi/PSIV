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
use bevy::window::{CursorMoved, Monitor, PrimaryWindow};
use kit_bevy_host::DisplayOutputTarget;
use psiv_data::settings::PlayerSettings;
use psiv_shell::pause_model::{PauseItem, PauseMenuState, PauseView};
use psiv_shell::sfx::UiChime;

use self::view::{sync_pause_drawer_system, sync_pause_fade_system};
use super::font::ShellFont;
use super::mods::{
    ModsInputQueries, ModsState, handle_open_mods_input, handle_title_mods_hud_input,
};
use super::nav::{
    PromptAction, ShellNavStack, ShellOverlay, can_open_pause_from_session,
    gamepad_button_prompt_action,
};
use super::options::{OptionsInputQueries, OptionsState, handle_open_options_input};
use super::theme::{OverlayBounds, PanelTransition, SCRIM_DRAWER, pause_drawer_scale};
use super::toast::{ToastState, ToastTone};
use super::widgets::{drawer_panel_node, scrim_node};
use crate::keymap::InputBindings;
use crate::session_host::{HostUpdateSet, PsivSessionResource};
use crate::windowed::SettingsState;

/// Optional overlay opened immediately on host startup (for `--open-pause-drawer`,
/// `--open-options`, or `--open-mods` CLI preview/verification flags).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ShellInitialOverlay {
    #[default]
    None,
    Pause,
    Options,
    Mods,
}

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
    pending_screenshot: Option<u8>,
    pending_chime: Option<UiChime>,
    pending_toast: Option<(ToastTone, String, String)>,
    options_axis_was_active: bool,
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
            pending_screenshot: None,
            pending_chime: None,
            pending_toast: None,
            options_axis_was_active: false,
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

    /// Pushes [`ShellOverlay::Options`] onto the overlay stack.
    pub fn open_options(&mut self) {
        self.nav.push(ShellOverlay::Options);
        self.close_grace_frames = 2;
        self.status_notice = None;
    }

    /// Pops [`ShellOverlay::Options`] while keeping a 2-frame close grace window
    /// and refreshing Pause focus visuals if Pause sits beneath Options.
    pub fn close_options(&mut self) {
        self.nav.close(ShellOverlay::Options);
        self.close_grace_frames = 2;
        self.dirty_focus = true;
    }

    /// Returns `true` while [`ShellOverlay::Options`] is logically open.
    #[must_use]
    pub fn options_open(&self) -> bool {
        self.nav.is_open(ShellOverlay::Options)
    }

    /// Pushes [`ShellOverlay::Mods`] onto the overlay stack.
    pub fn open_mods(&mut self) {
        self.nav.push(ShellOverlay::Mods);
        self.close_grace_frames = 2;
        self.status_notice = None;
    }

    /// Pops [`ShellOverlay::Mods`] while keeping a 2-frame close grace window
    /// and refreshing Pause focus visuals if Pause sits beneath Mods.
    pub fn close_mods(&mut self) {
        self.nav.close(ShellOverlay::Mods);
        self.close_grace_frames = 2;
        self.dirty_focus = true;
    }

    /// Closes every active overlay after a live mod reload and arms close grace.
    pub fn close_all_for_reload(&mut self) {
        self.nav.clear();
        // Pause was either already closed or occluded behind the Mods modal,
        // so snap its transition closed instead of fading it back onto screen.
        self.transition.set_open(false, true);
        self.close_grace_frames = 2;
        self.status_notice = None;
    }

    /// Returns `true` while [`ShellOverlay::Mods`] is logically open.
    #[must_use]
    pub fn mods_open(&self) -> bool {
        self.nav.is_open(ShellOverlay::Mods)
    }

    /// Pushes [`ShellOverlay::Setup`] onto the overlay stack.
    pub fn open_setup(&mut self) {
        self.nav.push(ShellOverlay::Setup);
        self.close_grace_frames = 2;
        self.status_notice = None;
    }

    /// Pops [`ShellOverlay::Setup`] while arming close grace.
    pub fn close_setup(&mut self) {
        self.nav.close(ShellOverlay::Setup);
        self.close_grace_frames = 2;
        self.status_notice = None;
    }

    /// Returns `true` while [`ShellOverlay::Setup`] is logically open.
    #[must_use]
    pub fn setup_open(&self) -> bool {
        self.nav.is_open(ShellOverlay::Setup)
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

    /// Returns `true` while the Pause / System drawer remains visible (open or fading out,
    /// and not covered by the Options, Mods, or Setup overlay).
    #[must_use]
    pub fn pause_drawer_visible(&self) -> bool {
        self.transition.is_visible()
            && !self.options_open()
            && !self.mods_open()
            && !self.setup_open()
    }

    /// Consumes and returns any pending Quit-to-Desktop request from the Pause menu.
    pub fn take_pending_quit(&mut self) -> bool {
        std::mem::take(&mut self.pending_quit)
    }

    /// Consumes and returns any deferred screenshot capture request from Pause.
    pub fn take_pending_screenshot(&mut self) -> Option<u8> {
        self.pending_screenshot.take()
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
    /// awaits a later shell milestone (`Screenshot`).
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

/// Installs [`ShellFont`], [`ShellState`], [`OptionsState`], [`ModsState`],
/// [`ShellUiCamera`], the `PauseDrawerRoot`, `OptionsOverlayRoot`, `ModsHudRoot`,
/// and `ModsOverlayRoot` hierarchies, and `PreUpdate`/`Update` shell systems onto `app`.
pub fn install_shell(
    app: &mut App,
    settings: PlayerSettings,
    initial_overlay: ShellInitialOverlay,
    mod_title_state: Option<psiv_shell::mod_ui::ModTitleState>,
) {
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
    let (persistence_notice, persistence_is_error) = app
        .world()
        .get_resource::<SettingsState>()
        .map_or((None, false), |s| {
            if let Some(err) = s.status_note() {
                (Some(err), true)
            } else {
                (s.load_notice(), false)
            }
        });
    let mut state = ShellState::new(settings.clone());
    match initial_overlay {
        ShellInitialOverlay::None => {}
        ShellInitialOverlay::Pause => state.open_pause(on_title, true),
        ShellInitialOverlay::Options => state.open_options(),
        ShellInitialOverlay::Mods => state.open_mods(),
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
        node.display = if initial_overlay == ShellInitialOverlay::Pause {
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

    super::options::install_options_ui(
        app,
        ui_cam,
        &settings,
        persistence_notice,
        persistence_is_error,
        initial_overlay == ShellInitialOverlay::Options,
    );
    super::mods::install_mods_ui(
        app,
        ui_cam,
        &settings,
        mod_title_state.unwrap_or_else(ModsState::default_title_state),
        initial_overlay == ShellInitialOverlay::Mods,
    );
    super::hud::install_corner_hud_ui(app, ui_cam, &settings);
    super::toast::install_toast_ui(app, ui_cam, &settings);

    app.add_systems(
        PreUpdate,
        shell_input_system
            .in_set(ShellDrawerInputSet)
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

/// Shared keyboard, mouse, wheel, gamepad, and frame-time inputs for active
/// shell overlays.
#[derive(SystemParam)]
pub(super) struct ShellInputCommon<'w, 's> {
    pub(super) time: Res<'w, Time>,
    pub(super) keys: Res<'w, ButtonInput<KeyCode>>,
    pub(super) mouse: Option<Res<'w, ButtonInput<MouseButton>>>,
    pub(super) cursor_moved: MessageReader<'w, 's, CursorMoved>,
    pub(super) mouse_wheel: MessageReader<'w, 's, MouseWheel>,
    pub(super) gamepads: Query<'w, 's, &'static Gamepad>,
}

#[derive(SystemParam)]
struct PauseInputQueries<'w, 's> {
    menu_buttons: Query<'w, 's, (&'static PauseMenuButton, &'static RelativeCursorPosition)>,
    confirm_buttons: Query<'w, 's, (&'static PauseConfirmButton, &'static RelativeCursorPosition)>,
    back_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<PauseBackButton>>,
}

fn options_trigger_just_pressed(
    keys: &ButtonInput<KeyCode>,
    gamepads: &Query<&Gamepad>,
    bindings: Option<&InputBindings>,
    prev_axis_active: &mut bool,
) -> bool {
    if let Some(b) = bindings {
        b.options_triggered(keys, gamepads.iter(), prev_axis_active)
    } else {
        *prev_axis_active = false;
        keys.just_pressed(KeyCode::F1)
            || gamepads
                .iter()
                .any(|gp| gp.just_pressed(GamepadButton::Select))
    }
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

pub(super) fn move_delta(keys: &ButtonInput<KeyCode>, gamepads: &Query<&Gamepad>) -> i32 {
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

fn open_options_overlay(
    shell: &mut ShellState,
    options: &mut OptionsState,
    settings_state: Option<&SettingsState>,
    viewport: Vec2,
) {
    let settings = shell.settings.clone();
    let instant = settings.graphics.reduce_flashes;
    let (notice, is_error) = settings_state.map_or((None, false), |s| {
        if let Some(err) = s.status_note() {
            (Some(err), true)
        } else {
            (s.load_notice(), false)
        }
    });
    shell.open_options();
    options.open(&settings, notice, is_error, viewport, instant);
}

fn open_mods_overlay(shell: &mut ShellState, mods: &mut ModsState, viewport: Vec2) {
    let settings = shell.settings.clone();
    shell.open_mods();
    mods.open(
        viewport,
        settings.graphics.ui_scale_pct,
        settings.input.controller_glyphs,
        settings.graphics.reduce_flashes,
    );
}

struct PauseLaunchTargets<'a> {
    options: &'a mut OptionsState,
    mods: &'a mut ModsState,
    settings_state: Option<&'a SettingsState>,
    viewport: Vec2,
}

fn activate_pause_item(
    shell: &mut ShellState,
    targets: &mut PauseLaunchTargets<'_>,
    item: PauseItem,
) {
    let instant = shell.settings.graphics.reduce_flashes;
    match item {
        PauseItem::Resume => {
            shell.pending_chime = Some(UiChime::Cancel);
            shell.close_pause(instant);
        }
        PauseItem::Options => {
            shell.pending_chime = Some(UiChime::Confirm);
            open_options_overlay(
                shell,
                targets.options,
                targets.settings_state,
                targets.viewport,
            );
        }
        PauseItem::Mods => {
            shell.pending_chime = Some(UiChime::Confirm);
            open_mods_overlay(shell, targets.mods, targets.viewport);
        }
        PauseItem::ControlsLegend => {
            shell.pending_chime = Some(UiChime::Confirm);
            shell.pause.enter_legend();
            shell.legend_scroll_y = 0.0;
            shell.status_notice = None;
            shell.dirty_layout = true;
        }
        PauseItem::Screenshot => {
            shell.close_pause(true);
            shell.pending_screenshot = Some(2);
        }
        PauseItem::ReturnToTitle => {
            shell.pending_chime = Some(UiChime::Confirm);
            shell.pause.enter_confirm_title();
            shell.status_notice = None;
            shell.dirty_layout = true;
        }
        PauseItem::Quit => {
            shell.pending_chime = Some(UiChime::Confirm);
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
        shell.pending_chime = Some(UiChime::Cancel);
        shell.pause.back_to_menu();
        shell.status_notice = None;
        shell.dirty_layout = true;
    } else {
        shell.pending_chime = Some(UiChime::Confirm);
        if session.is_some_and(PsivSessionResource::return_to_title) {
            shell.pending_toast = Some((
                ToastTone::Info,
                "Returned to Title".to_owned(),
                "Title screen restored.".to_owned(),
            ));
        }
        shell.close_pause(instant);
    }
}

fn handle_open_pause_input(
    common: &mut ShellInputCommon<'_, '_>,
    ui: &PauseInputQueries<'_, '_>,
    shell: &mut ShellState,
    targets: &mut PauseLaunchTargets<'_>,
    session: Option<&mut PsivSessionResource>,
) {
    let instant = shell.settings.graphics.reduce_flashes;
    let glyphs = shell.settings.input.controller_glyphs;

    let pointer_moved = common.cursor_moved.read().count() > 0;
    let wheel_scroll_y: f32 = common
        .mouse_wheel
        .read()
        .map(|ev| match ev.unit {
            MouseScrollUnit::Line => -ev.y * LEGEND_SCROLL_STEP_PX,
            MouseScrollUnit::Pixel => -ev.y,
        })
        .sum();

    let mut confirm = common.keys.just_pressed(KeyCode::Enter)
        || common.keys.just_pressed(KeyCode::NumpadEnter)
        || common.keys.just_pressed(KeyCode::Space)
        || common.keys.just_pressed(KeyCode::KeyZ);
    let mut cancel = common.keys.just_pressed(KeyCode::Escape)
        || common.keys.just_pressed(KeyCode::KeyX)
        || common.keys.just_pressed(KeyCode::F10)
        || common.keys.just_pressed(KeyCode::Pause);

    for gp in &common.gamepads {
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
        shell.pending_chime = Some(UiChime::Cancel);
        if shell.pause.view == PauseView::Menu {
            shell.close_pause(instant);
        } else {
            shell.pause.back_to_menu();
            shell.status_notice = None;
            shell.dirty_layout = true;
        }
        return;
    }

    let left_clicked = common
        .mouse
        .as_deref()
        .is_some_and(|m| m.just_pressed(MouseButton::Left));
    match shell.pause.view {
        PauseView::Menu => {
            for (btn, cursor) in &ui.menu_buttons {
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
                        activate_pause_item(shell, targets, item);
                        return;
                    }
                }
            }
            let delta = move_delta(&common.keys, &common.gamepads);
            if shell.pause.move_selection(delta) {
                shell.pending_chime = Some(UiChime::Move);
                shell.status_notice = None;
                shell.dirty_focus = true;
            }
            if confirm {
                let item = shell.pause.selected_item();
                activate_pause_item(shell, targets, item);
            }
        }
        PauseView::ControlsLegend => {
            if (left_clicked && ui.back_buttons.iter().any(|c| c.cursor_over())) || confirm {
                shell.pending_chime = Some(UiChime::Cancel);
                shell.pause.back_to_menu();
                shell.status_notice = None;
                shell.dirty_layout = true;
                return;
            }
            let delta = move_delta(&common.keys, &common.gamepads);
            let scroll_delta = (delta as f32 * LEGEND_SCROLL_STEP_PX) + wheel_scroll_y;
            if scroll_delta.abs() > f32::EPSILON {
                shell.legend_scroll_y = (shell.legend_scroll_y + scroll_delta).max(0.0);
            }
        }
        PauseView::ConfirmReturnToTitle => {
            for (btn, cursor) in &ui.confirm_buttons {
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
            let delta = move_delta(&common.keys, &common.gamepads);
            let moved = if delta != 0 {
                shell.pause.move_selection(delta)
            } else if horizontal_moved(&common.keys, &common.gamepads) {
                shell.pause.move_selection(1)
            } else {
                false
            };
            if moved {
                shell.pending_chime = Some(UiChime::Move);
                shell.dirty_focus = true;
            }
            if confirm {
                let choice = shell.pause.confirm_selected;
                activate_confirm_choice(shell, choice, session);
            }
        }
    }
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ShellDrawerInputSet;

#[derive(SystemParam)]
struct ShellInputContext<'w, 's> {
    shell: ResMut<'w, ShellState>,
    options: ResMut<'w, OptionsState>,
    mods: ResMut<'w, ModsState>,
    pause_ui: PauseInputQueries<'w, 's>,
    options_ui: OptionsInputQueries<'w, 's>,
    mods_ui: ModsInputQueries<'w, 's>,
    session: Option<ResMut<'w, PsivSessionResource>>,
    settings_state: Option<ResMut<'w, SettingsState>>,
    bindings: Option<Res<'w, InputBindings>>,
    audio: Option<ResMut<'w, crate::audio::Output>>,
    toast: Option<ResMut<'w, ToastState>>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    monitors: Query<'w, 's, (), With<Monitor>>,
}

fn shell_input_system(mut common: ShellInputCommon<'_, '_>, mut ctx: ShellInputContext<'_, '_>) {
    shell_input_inner(&mut common, &mut ctx);
    let ui_scale_pct = ctx.shell.settings.graphics.ui_scale_pct;
    if let Some(toast) = ctx.toast.as_deref_mut() {
        toast.set_ui_scale_pct(ui_scale_pct);
        for req in [
            ctx.options.take_pending_toast(),
            ctx.shell.pending_toast.take(),
        ]
        .into_iter()
        .flatten()
        {
            toast.push(req.0, &req.1, &req.2);
        }
    } else {
        ctx.options.take_pending_toast();
        ctx.shell.pending_toast = None;
    }
    if let Some(chime) = ctx
        .options
        .take_pending_chime()
        .or_else(|| ctx.shell.pending_chime.take())
        && let Some(audio) = ctx.audio.as_deref_mut()
    {
        audio.play_ui_chime(chime);
    }
}

fn shell_input_inner(common: &mut ShellInputCommon<'_, '_>, ctx: &mut ShellInputContext<'_, '_>) {
    let viewport = ctx
        .windows
        .single()
        .map_or(Vec2::new(960.0, 672.0), |w| w.resolution.size());
    let monitor_count = ctx.monitors.iter().count().clamp(1, 8) as u8;
    let options_trigger = options_trigger_just_pressed(
        &common.keys,
        &common.gamepads,
        ctx.bindings.as_deref(),
        &mut ctx.shell.options_axis_was_active,
    );

    match ctx.shell.nav.top() {
        Some(ShellOverlay::Mods) => {
            ctx.shell.close_grace_frames = 2;
            handle_open_mods_input(common, &ctx.mods_ui, &mut ctx.shell, &mut ctx.mods);
            return;
        }
        Some(ShellOverlay::Options) => {
            ctx.shell.close_grace_frames = 2;
            handle_open_options_input(
                common,
                &ctx.options_ui,
                &mut ctx.shell,
                &mut ctx.options,
                ctx.settings_state.as_deref_mut(),
                options_trigger,
                monitor_count,
            );
            return;
        }
        Some(ShellOverlay::Pause) => {
            ctx.shell.close_grace_frames = 2;
            if ctx.shell.pause.view == PauseView::Menu && options_trigger {
                common.cursor_moved.clear();
                common.mouse_wheel.clear();
                open_options_overlay(
                    &mut ctx.shell,
                    &mut ctx.options,
                    ctx.settings_state.as_deref(),
                    viewport,
                );
                return;
            }
            let mut targets = PauseLaunchTargets {
                options: &mut ctx.options,
                mods: &mut ctx.mods,
                settings_state: ctx.settings_state.as_deref(),
                viewport,
            };
            handle_open_pause_input(
                common,
                &ctx.pause_ui,
                &mut ctx.shell,
                &mut targets,
                ctx.session.as_deref_mut(),
            );
            return;
        }
        Some(_) => {
            common.cursor_moved.clear();
            common.mouse_wheel.clear();
            ctx.shell.close_grace_frames = 2;
            return;
        }
        None => {}
    }

    // Drain pointer/wheel readers while no overlay is open so buffered movement
    // does not replay on the opening frame.
    common.cursor_moved.clear();
    common.mouse_wheel.clear();

    if ctx.shell.close_grace_frames > 0 {
        ctx.shell.close_grace_frames -= 1;
        return;
    }

    let title_phase = ctx
        .session
        .as_deref()
        .and_then(|s| s.session().title())
        .map(|t| t.phase);
    if handle_title_mods_hud_input(
        common,
        &ctx.mods_ui,
        &mut ctx.shell,
        &mut ctx.mods,
        title_phase,
        viewport,
    ) {
        return;
    }

    if options_trigger {
        open_options_overlay(
            &mut ctx.shell,
            &mut ctx.options,
            ctx.settings_state.as_deref(),
            viewport,
        );
        return;
    }

    let (trigger, esc_down) = pause_trigger_just_pressed(&common.keys, &common.gamepads);
    if !trigger {
        return;
    }

    let allowed = !esc_down
        || ctx
            .session
            .as_deref()
            .is_some_and(can_open_pause_from_session);
    if allowed {
        let on_title = ctx
            .session
            .as_deref()
            .is_some_and(|s| s.session().title().is_some());
        let instant = ctx.shell.settings.graphics.reduce_flashes;
        ctx.shell.pending_chime = Some(UiChime::Confirm);
        ctx.shell.open_pause(on_title, instant);
    }
}
