//! Slate-Indigo Glass first-run [`PackSetup`](SetupScreenMode::PackSetup)
//! and startup [`ModError`](SetupScreenMode::ModError) Bevy UI overlays.

mod view;

use std::path::PathBuf;

use bevy::input::InputSystems;
use bevy::prelude::*;
use bevy::ui::{RelativeCursorPosition, UiSystems};
use psiv_data::settings::{ControllerGlyphs, PlayerSettings};
use psiv_shell::install::Install;
use psiv_shell::mod_ui::ModErrorView;
use psiv_shell::pack_setup_scan::RomCandidate;

use super::ShellUiCamera;
use super::nav::{PromptAction, ShellOverlay, gamepad_button_prompt_action};
use super::pause_drawer::{ShellInputCommon, ShellState, move_delta};
use crate::session_host::HostUpdateSet;
use crate::windowed::presentation::AlgoStarfieldTexture;

/// Render z-index placing full-screen setup / recovery screens above Pause
/// (`100`), Options (`200`), and Mods (`300`).
pub const SHELL_SETUP_Z_INDEX: i32 = 400;

pub(super) const DEFAULT_VIEWPORT: Vec2 = Vec2::new(960.0, 672.0);
const SETUP_FALLBACK_BG: Color = Color::srgb(0.03, 0.05, 0.11);

/// Discrete action activated from either [`SetupScreenMode::PackSetup`] or
/// [`SetupScreenMode::ModError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupAction {
    BuildDiscovered,
    Rescan,
    PlaySandbox,
    CancelBuild,
    ApplySuggestedOrder,
    DisableModAndRetry,
    RetryMods,
    LaunchUnmodified,
}

/// Logical screen state driving [`SetupOverlayRoot`].
#[derive(Clone, Debug, PartialEq)]
pub enum SetupScreenMode {
    Hidden,
    PackSetup {
        install: Install,
        pack: PathBuf,
        overridden: bool,
        problem: Option<String>,
        discovered: Option<RomCandidate>,
        building: bool,
        cancelling: bool,
        progress_pct: Option<f32>,
        status: String,
    },
    ModError {
        view: ModErrorView,
        status: Option<String>,
    },
}

/// Authoritative setup / mod-error screen resource owned by the Bevy shell.
#[derive(Resource, Clone, Debug)]
pub struct SetupState {
    mode: SetupScreenMode,
    pub(super) selected: usize,
    pending_action: Option<SetupAction>,
    pub(super) glyphs: ControllerGlyphs,
    pub(super) ui_scale_pct: u8,
    pub(super) last_viewport: Vec2,
    pub(super) dirty_layout: bool,
    pub(super) dirty_focus: bool,
    pub(super) dirty_status: bool,
}

impl SetupState {
    /// Creates a hidden [`SetupState`] styled from initial player `settings`.
    #[must_use]
    pub fn new(settings: &PlayerSettings) -> Self {
        Self {
            mode: SetupScreenMode::Hidden,
            selected: 0,
            pending_action: None,
            glyphs: settings.input.controller_glyphs,
            ui_scale_pct: settings.graphics.ui_scale_pct,
            last_viewport: DEFAULT_VIEWPORT,
            dirty_layout: true,
            dirty_focus: false,
            dirty_status: false,
        }
    }

    /// Enters [`SetupScreenMode::PackSetup`].
    pub fn show_pack_setup(
        &mut self,
        install: Install,
        pack: PathBuf,
        overridden: bool,
        problem: Option<String>,
        discovered: Option<RomCandidate>,
    ) {
        let status = discovered.as_ref().map_or_else(String::new, |rom| {
            format!("Verified US retail ROM found: {}", rom.file_name)
        });
        self.mode = SetupScreenMode::PackSetup {
            install,
            pack,
            overridden,
            problem,
            discovered,
            building: false,
            cancelling: false,
            progress_pct: None,
            status,
        };
        self.selected = 0;
        self.pending_action = None;
        self.dirty_layout = true;
        self.dirty_focus = true;
        self.dirty_status = true;
    }

    /// Enters [`SetupScreenMode::ModError`].
    pub fn show_mod_error(&mut self, view: ModErrorView) {
        self.mode = SetupScreenMode::ModError { view, status: None };
        self.selected = 0;
        self.pending_action = None;
        self.dirty_layout = true;
        self.dirty_focus = true;
        self.dirty_status = true;
    }

    /// Hides the setup/error overlay and clears any unconsumed pending action.
    pub fn hide(&mut self) {
        if !matches!(self.mode, SetupScreenMode::Hidden) {
            self.dirty_layout = true;
        }
        self.mode = SetupScreenMode::Hidden;
        self.selected = 0;
        self.pending_action = None;
        self.dirty_focus = false;
        self.dirty_status = false;
    }

    /// Updates discovered ROM candidate and status text while idle in `PackSetup`.
    pub fn set_discovered(&mut self, discovered: Option<RomCandidate>, report_empty: bool) {
        let SetupScreenMode::PackSetup {
            discovered: slot,
            building,
            status,
            ..
        } = &mut self.mode
        else {
            return;
        };
        let next_status = match &discovered {
            Some(rom) => format!("Verified US retail ROM found: {}", rom.file_name),
            None if report_empty => "No verified US retail ROM found in roms/ folders.".to_owned(),
            None => String::new(),
        };
        let button_changed = *slot != discovered;
        *slot = discovered;
        *building = false;
        *status = next_status;
        self.selected = 0;
        if button_changed {
            self.dirty_layout = true;
        }
        self.dirty_focus = true;
        self.dirty_status = true;
    }

    /// Updates active in-process build progress and status without rebuilding
    /// existing widgets unless transitioning into `building` or `cancelling`.
    pub fn set_build_progress(&mut self, cancelling: bool, pct: Option<f32>, status_text: String) {
        let SetupScreenMode::PackSetup {
            building,
            cancelling: prev_cancelling,
            progress_pct,
            status,
            ..
        } = &mut self.mode
        else {
            return;
        };
        let structural_change = !*building || *prev_cancelling != cancelling;
        *building = true;
        *prev_cancelling = cancelling;
        *progress_pct = Some(pct.or(*progress_pct).unwrap_or(5.0).clamp(0.0, 100.0));
        *status = status_text;
        if structural_change {
            self.selected = 0;
            self.dirty_layout = true;
            self.dirty_focus = true;
        }
        self.dirty_status = true;
    }

    /// Marks any active build finished without starting playback (error or cancel)
    /// or sets a status note on `ModError`.
    pub fn set_status(&mut self, next_status: impl Into<String>) {
        let text = next_status.into();
        match &mut self.mode {
            SetupScreenMode::Hidden => {}
            SetupScreenMode::PackSetup {
                building,
                cancelling,
                progress_pct,
                status,
                ..
            } => {
                let was_building = *building;
                *building = false;
                *cancelling = false;
                *progress_pct = None;
                *status = text;
                if was_building {
                    self.selected = 0;
                    self.dirty_layout = true;
                    self.dirty_focus = true;
                }
                self.dirty_status = true;
            }
            SetupScreenMode::ModError { status, .. } => {
                *status = (!text.is_empty()).then_some(text);
                self.dirty_status = true;
            }
        }
    }

    /// Synchronizes player settings (glyphs / UI scale) from `settings`.
    pub fn sync_from_settings(&mut self, settings: &PlayerSettings) {
        if self.glyphs != settings.input.controller_glyphs
            || self.ui_scale_pct != settings.graphics.ui_scale_pct
        {
            self.glyphs = settings.input.controller_glyphs;
            self.ui_scale_pct = settings.graphics.ui_scale_pct;
            if self.is_visible() {
                self.dirty_layout = true;
                self.dirty_focus = true;
            }
        }
    }

    /// Consumes and returns the next pending action activated by UI input.
    pub fn take_pending_action(&mut self) -> Option<SetupAction> {
        self.pending_action.take()
    }

    /// Current logical mode.
    #[must_use]
    pub const fn mode(&self) -> &SetupScreenMode {
        &self.mode
    }

    /// Currently focused button index inside [`Self::visible_actions`].
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Returns `true` when either `PackSetup` or `ModError` is shown.
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        !matches!(self.mode, SetupScreenMode::Hidden)
    }

    /// Returns `true` while showing [`SetupScreenMode::PackSetup`].
    #[must_use]
    pub const fn is_pack_setup(&self) -> bool {
        matches!(self.mode, SetupScreenMode::PackSetup { .. })
    }

    /// Returns `true` while showing [`SetupScreenMode::ModError`].
    #[must_use]
    pub const fn is_mod_error(&self) -> bool {
        matches!(self.mode, SetupScreenMode::ModError { .. })
    }

    /// Active status message if non-empty.
    #[must_use]
    pub fn status(&self) -> Option<&str> {
        match &self.mode {
            SetupScreenMode::Hidden => None,
            SetupScreenMode::PackSetup { status, .. } => (!status.is_empty()).then_some(status),
            SetupScreenMode::ModError { status, .. } => status.as_deref(),
        }
    }

    /// Ordered visible buttons `(action, label)` for the active mode.
    #[must_use]
    pub fn visible_actions(&self) -> Vec<(SetupAction, String)> {
        match &self.mode {
            SetupScreenMode::Hidden => Vec::new(),
            SetupScreenMode::PackSetup {
                discovered,
                building,
                cancelling,
                ..
            } => {
                if *building {
                    let label = if *cancelling {
                        "Cancelling...".to_owned()
                    } else {
                        "Cancel".to_owned()
                    };
                    return vec![(SetupAction::CancelBuild, label)];
                }
                let mut actions = Vec::with_capacity(3);
                if let Some(candidate) = discovered {
                    actions.push((
                        SetupAction::BuildDiscovered,
                        format!("Build from {}", candidate.file_name),
                    ));
                }
                actions.push((SetupAction::Rescan, "Rescan".to_owned()));
                actions.push((SetupAction::PlaySandbox, "Play Sandbox (No ROM)".to_owned()));
                actions
            }
            SetupScreenMode::ModError { view, .. } => {
                let mut actions = Vec::with_capacity(4);
                if view.suggestion.is_some() {
                    actions.push((
                        SetupAction::ApplySuggestedOrder,
                        "Apply Suggested Order & Retry".to_owned(),
                    ));
                }
                if let Some((label, _)) = &view.disable {
                    actions.push((SetupAction::DisableModAndRetry, label.clone()));
                }
                actions.push((SetupAction::RetryMods, "Retry".to_owned()));
                actions.push((
                    SetupAction::LaunchUnmodified,
                    "Launch Unmodified".to_owned(),
                ));
                actions
            }
        }
    }

    /// Moves focus selection across visible actions with wraparound.
    pub fn move_selection(&mut self, delta: i32) -> bool {
        let count = self.visible_actions().len();
        if count == 0 || delta == 0 {
            return false;
        }
        let next = (self.selected.min(count - 1) as isize + delta as isize)
            .rem_euclid(count as isize) as usize;
        if next == self.selected {
            return false;
        }
        self.selected = next;
        self.dirty_focus = true;
        true
    }

    /// Queues the currently focused action if any.
    pub fn activate_selected(&mut self) -> Option<SetupAction> {
        let actions = self.visible_actions();
        let &(action, _) = actions.get(self.selected.min(actions.len().saturating_sub(1)))?;
        if action == SetupAction::CancelBuild
            && matches!(
                self.mode,
                SetupScreenMode::PackSetup {
                    cancelling: true,
                    ..
                }
            )
        {
            return None;
        }
        self.pending_action = Some(action);
        Some(action)
    }

    /// Queues `action` directly when triggered cleanly (for example tests or `Esc` cancel).
    pub fn queue_action(&mut self, action: SetupAction) {
        self.pending_action = Some(action);
    }
}

/// Root UI marker for the full-screen setup / mod-error screen.
#[derive(Component)]
pub struct SetupOverlayRoot;

#[derive(Component)]
pub(super) struct SetupContentHost;

#[derive(Component)]
pub(super) struct SetupProgressTrack;

#[derive(Component)]
pub(super) struct SetupProgressFill;

#[derive(Component)]
pub(super) struct SetupStatusText;

/// Interactive button marker storing its button index inside `visible_actions()`.
#[derive(Component, Clone, Copy)]
pub struct SetupActionButton(pub usize);

#[derive(Component, Clone, Copy)]
pub(super) struct SetupActionLabel(pub(super) usize);

/// Registers [`SetupState`], spawns [`SetupOverlayRoot`], and attaches
/// setup input/sync systems onto `app`.
pub fn install_setup_ui(app: &mut App, settings: &PlayerSettings) {
    let state = SetupState::new(settings);
    let ui_cam = {
        let world = app.world_mut();
        let mut cam_q = world.query_filtered::<Entity, With<ShellUiCamera>>();
        cam_q
            .single(world)
            .expect("install_shell must spawn ShellUiCamera before install_setup_ui")
    };
    let starfield = app
        .world()
        .get_resource::<AlgoStarfieldTexture>()
        .map(|res| res.image.clone());

    let root_id = {
        let world = app.world_mut();
        let mut entity = world.spawn((
            SetupOverlayRoot,
            UiTargetCamera(ui_cam),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(SETUP_FALLBACK_BG),
            GlobalZIndex(SHELL_SETUP_Z_INDEX),
        ));
        if let Some(tex) = starfield {
            entity.insert(ImageNode::new(tex));
        }
        let id = entity.id();
        entity.with_children(|root| {
            root.spawn((
                SetupContentHost,
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    flex_direction: FlexDirection::Column,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
            ));
        });
        id
    };
    let _ = root_id;

    app.insert_resource(state);
    app.add_systems(
        PreUpdate,
        setup_input_system
            .after(InputSystems)
            .after(UiSystems::Focus)
            .after(super::pause_drawer::ShellDrawerInputSet),
    );
    app.add_systems(
        Update,
        view::sync_setup_ui_system.in_set(HostUpdateSet::SyncDisplay),
    );
}

fn horizontal_nav_delta(keys: &ButtonInput<KeyCode>, gamepads: &Query<&Gamepad>) -> i32 {
    let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    let prev = keys.just_pressed(KeyCode::ArrowLeft)
        || keys.just_pressed(KeyCode::KeyA)
        || (shift && keys.just_pressed(KeyCode::Tab))
        || gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadLeft));
    let next = keys.just_pressed(KeyCode::ArrowRight)
        || keys.just_pressed(KeyCode::KeyD)
        || (!shift && keys.just_pressed(KeyCode::Tab))
        || gamepads
            .iter()
            .any(|gp| gp.just_pressed(GamepadButton::DPadRight));
    if prev && !next {
        -1
    } else if next && !prev {
        1
    } else {
        0
    }
}

fn setup_input_system(
    mut common: ShellInputCommon<'_, '_>,
    shell: Res<ShellState>,
    mut setup: ResMut<SetupState>,
    buttons: Query<(&SetupActionButton, &RelativeCursorPosition)>,
) {
    if shell.nav().top() != Some(ShellOverlay::Setup) || !setup.is_visible() {
        common.cursor_moved.clear();
        common.mouse_wheel.clear();
        return;
    }
    let _ = common.mouse_wheel.read().count();

    let pointer_moved = common.cursor_moved.read().count() > 0;
    let left_clicked = common
        .mouse
        .as_deref()
        .is_some_and(|m| m.just_pressed(MouseButton::Left));
    let glyphs = shell.settings().input.controller_glyphs;

    let mut confirm = common.keys.just_pressed(KeyCode::Enter)
        || common.keys.just_pressed(KeyCode::NumpadEnter)
        || common.keys.just_pressed(KeyCode::Space)
        || common.keys.just_pressed(KeyCode::KeyZ);
    let mut cancel =
        common.keys.just_pressed(KeyCode::Escape) || common.keys.just_pressed(KeyCode::KeyX);

    for gp in &common.gamepads {
        for btn in [GamepadButton::South, GamepadButton::East] {
            if gp.just_pressed(btn) {
                match gamepad_button_prompt_action(glyphs, btn) {
                    Some(PromptAction::Confirm) => confirm = true,
                    Some(PromptAction::Cancel) => cancel = true,
                    _ => {}
                }
            }
        }
    }

    if cancel
        && matches!(
            setup.mode(),
            SetupScreenMode::PackSetup {
                building: true,
                cancelling: false,
                ..
            }
        )
    {
        setup.queue_action(SetupAction::CancelBuild);
        return;
    }

    let action_count = setup.visible_actions().len();
    for (btn, cursor) in &buttons {
        if btn.0 < action_count && cursor.cursor_over() {
            if pointer_moved && setup.selected() != btn.0 {
                setup.selected = btn.0;
                setup.dirty_focus = true;
            }
            if left_clicked {
                setup.selected = btn.0;
                setup.dirty_focus = true;
                setup.activate_selected();
                return;
            }
        }
    }

    let h_delta = horizontal_nav_delta(&common.keys, &common.gamepads);
    let v_delta = move_delta(&common.keys, &common.gamepads);
    let delta = if h_delta != 0 { h_delta } else { v_delta };
    if delta != 0 {
        setup.move_selection(delta);
    }

    if confirm {
        setup.activate_selected();
    }
}
