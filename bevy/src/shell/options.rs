//! Controller-first four-tab Options overlay (`Graphics`, `Audio`, `Gameplay`,
//! `Controls`) consuming `psiv_shell::options_model` / `options_nav` /
//! `options_rebind` and persisting live edits through [`SettingsState`].

mod input;
mod rebind;
mod rows;
mod setup;
mod view;

pub(super) use input::handle_open_options_input;
pub(super) use setup::install_options_ui;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui::RelativeCursorPosition;
use psiv_data::settings::{BindingSlot, ControllerGlyphs, PlayerSettings};
use psiv_shell::options_model::OptionsTab;
use psiv_shell::options_nav::{HoldRepeater, OptionsNavState, StickAxisState};
use psiv_shell::options_rebind::RebindListenState;
use psiv_shell::sfx::UiChime;

use super::theme::{OverlayBounds, OverlayRect, PanelTransition};
use super::toast::ToastTone;

/// Visual tone for [`OptionsStatusText`], avoiding string-matching in the view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum StatusTone {
    #[default]
    Info,
    Prompt,
    Error,
}

/// Global UI z-index for the Options overlay (above Pause drawer).
pub const SHELL_OPTIONS_Z_INDEX: i32 = 200;

/// Logical pixel scroll step per discrete mouse wheel tick inside Options.
pub const OPTIONS_ROW_SCROLL_STEP_PX: f32 = 44.0;

const RECT_LERP_DURATION_S: f32 = 0.14;
const DEFAULT_VIEWPORT: Vec2 = Vec2::new(960.0, 672.0);

#[derive(Component)]
pub struct OptionsOverlayRoot;

#[derive(Component)]
pub struct OptionsPanel;

#[derive(Component)]
pub struct OptionsHeaderBadge;

#[derive(Component)]
pub struct OptionsTabsBar;

#[derive(Component)]
pub struct OptionsRowsScroll;

#[derive(Component)]
pub struct OptionsRowsList;

#[derive(Component)]
pub struct OptionsDescriptionText;

#[derive(Component)]
pub struct OptionsStatusText;

#[derive(Component)]
pub struct OptionsFooter;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsTabButton(pub OptionsTab);

#[derive(Component)]
pub struct OptionsTabLabel;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsRowButton(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsRowStepButton {
    pub row: usize,
    pub delta: i32,
}

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsBindingSlotButton {
    pub row: usize,
    pub slot: BindingSlot,
}

#[derive(Component)]
pub struct OptionsResetTabButton;

#[derive(Component)]
pub struct OptionsCloseButton;

#[derive(Component)]
pub struct OptionsCloseLabel;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsRowLabel(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsRowValueText(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsRowModifiedDot(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsSliderFill(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsTogglePill(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsToggleText(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsBindingSlotLabel {
    pub row: usize,
    pub slot: BindingSlot,
}

#[derive(Component)]
pub struct OptionsDeadzoneFill;

#[derive(Component)]
pub struct OptionsDeadzoneMarker;

#[derive(Component)]
pub struct OptionsDeadzoneLabel;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OptionsScaledText(pub i32);

#[derive(Component)]
pub(crate) struct OptionsHeaderDivider;

#[derive(Component)]
pub(crate) struct OptionsDescriptionBox;

#[derive(Component)]
pub(crate) struct OptionsActionsBar;

/// Read-only mouse hit-testing queries for the open Options overlay.
#[derive(SystemParam)]
pub(super) struct OptionsInputQueries<'w, 's> {
    tab_buttons: Query<'w, 's, (&'static OptionsTabButton, &'static RelativeCursorPosition)>,
    row_buttons: Query<'w, 's, (&'static OptionsRowButton, &'static RelativeCursorPosition)>,
    step_buttons: Query<
        'w,
        's,
        (
            &'static OptionsRowStepButton,
            &'static RelativeCursorPosition,
        ),
    >,
    slot_buttons: Query<
        'w,
        's,
        (
            &'static OptionsBindingSlotButton,
            &'static RelativeCursorPosition,
        ),
    >,
    reset_tab_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<OptionsResetTabButton>>,
    close_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<OptionsCloseButton>>,
}

/// Authoritative runtime state for the four-tab Bevy Options overlay.
#[derive(Resource, Debug, Clone)]
pub struct OptionsState {
    pub(crate) nav: OptionsNavState,
    repeater: HoldRepeater,
    stick: StickAxisState,
    transition: PanelTransition,
    rect_from: OverlayRect,
    rect_current: OverlayRect,
    rect_target: OverlayRect,
    rect_elapsed_s: f32,
    listening_rebind: Option<RebindListenState>,
    rebind_axis_latched: [bool; 12],
    rebind_latch_seeded: bool,
    rebind_cooldown_s: f32,
    status_notice: Option<String>,
    pub(crate) status_tone: StatusTone,
    pending_toast: Option<(ToastTone, String, String)>,
    pending_chime: Option<UiChime>,
    pub(crate) scroll_y: f32,
    monitor_count: u8,
    deadzone_stick_mag: f32,
    gamepad_connected: bool,
    options_rendered_frames: u64,
    pub(crate) dirty_layout: bool,
    pub(crate) layout_rebuilt_this_frame: bool,
    pub(crate) dirty_values: bool,
    pub(crate) scroll_to_focused: bool,
    last_viewport: Vec2,
    pub(crate) last_chrome_scale: f32,
    last_ui_scale_pct: u8,
    last_glyphs: ControllerGlyphs,
    last_bindings_snapshot: PlayerSettings,
    last_tab: OptionsTab,
}

impl OptionsState {
    /// Creates an initially closed Options state aligned to `settings`.
    #[must_use]
    pub fn new(settings: &PlayerSettings) -> Self {
        let rect = OverlayBounds::for_viewport(DEFAULT_VIEWPORT, true).panel_rect;
        Self {
            nav: OptionsNavState::new(),
            repeater: HoldRepeater::new(),
            stick: StickAxisState::new(),
            transition: PanelTransition::new_closed(),
            rect_from: rect,
            rect_current: rect,
            rect_target: rect,
            rect_elapsed_s: RECT_LERP_DURATION_S,
            listening_rebind: None,
            rebind_axis_latched: [false; 12],
            rebind_latch_seeded: false,
            rebind_cooldown_s: 0.0,
            status_notice: None,
            status_tone: StatusTone::Info,
            pending_toast: None,
            pending_chime: None,
            scroll_y: 0.0,
            monitor_count: 1,
            deadzone_stick_mag: 0.0,
            gamepad_connected: false,
            options_rendered_frames: 0,
            dirty_layout: true,
            layout_rebuilt_this_frame: false,
            dirty_values: true,
            scroll_to_focused: false,
            last_viewport: DEFAULT_VIEWPORT,
            last_chrome_scale: -1.0,
            last_ui_scale_pct: settings.graphics.ui_scale_pct,
            last_glyphs: settings.input.controller_glyphs,
            last_bindings_snapshot: settings.clone(),
            last_tab: OptionsTab::Graphics,
        }
    }

    pub(crate) fn set_status(&mut self, tone: StatusTone, msg: impl Into<String>) {
        self.status_tone = tone;
        self.status_notice = Some(msg.into());
    }

    pub(crate) fn clear_status(&mut self) {
        self.status_notice = None;
        self.status_tone = StatusTone::Info;
    }

    pub(crate) fn queue_toast(&mut self, tone: ToastTone, title: &str, detail: &str) {
        self.pending_toast = Some((tone, title.to_owned(), detail.to_owned()));
    }

    pub(crate) fn queue_chime(&mut self, chime: UiChime) {
        self.pending_chime = Some(chime);
    }

    pub(crate) fn take_pending_toast(&mut self) -> Option<(ToastTone, String, String)> {
        self.pending_toast.take()
    }

    pub(crate) fn take_pending_chime(&mut self) -> Option<UiChime> {
        self.pending_chime.take()
    }

    /// Opens the Options overlay, snapping layout immediately when `instant` is true.
    pub fn open(
        &mut self,
        settings: &PlayerSettings,
        persistence_notice: Option<String>,
        persistence_is_error: bool,
        viewport: Vec2,
        instant: bool,
    ) {
        self.listening_rebind = None;
        self.rebind_axis_latched = [false; 12];
        self.rebind_latch_seeded = false;
        self.repeater.clear();
        self.stick.clear();
        self.rebind_cooldown_s = 0.0;
        self.transition.set_open(true, instant);
        self.last_viewport = viewport;
        self.last_ui_scale_pct = settings.graphics.ui_scale_pct;
        self.last_glyphs = settings.input.controller_glyphs;
        self.last_bindings_snapshot = settings.clone();
        self.last_tab = self.nav.tab();
        self.snap_rect(viewport);
        if let Some(notice) = persistence_notice {
            let tone = if persistence_is_error {
                StatusTone::Error
            } else {
                StatusTone::Info
            };
            self.set_status(tone, notice);
        } else if let Some(hint) = tab_hint(self.nav.tab(), settings) {
            self.set_status(StatusTone::Info, hint);
        } else {
            self.clear_status();
        }
        self.dirty_layout = true;
        self.layout_rebuilt_this_frame = false;
        self.dirty_values = true;
        self.scroll_to_focused = true;
        self.last_chrome_scale = -1.0;
    }

    /// Closes the Options overlay with optional animated fade.
    pub fn close(&mut self, instant: bool) {
        self.listening_rebind = None;
        self.rebind_axis_latched = [false; 12];
        self.rebind_latch_seeded = false;
        self.layout_rebuilt_this_frame = false;
        self.repeater.clear();
        self.stick.clear();
        self.transition.set_open(false, instant);
    }

    /// Returns `true` when the Options overlay logically considers itself open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.transition.is_open()
    }

    /// Returns `true` while the Options overlay remains visible (open or fading out).
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.transition.is_visible()
    }

    /// Returns `true` while waiting for a key, gamepad button, or axis rebind press.
    #[must_use]
    pub const fn is_listening(&self) -> bool {
        self.listening_rebind.is_some()
    }

    /// Active Options tab (`Graphics`, `Audio`, `Gameplay`, or `Controls`).
    #[must_use]
    pub const fn tab(&self) -> OptionsTab {
        self.nav.tab()
    }

    /// Focused row index on the active tab.
    #[must_use]
    pub const fn focused_row(&self) -> usize {
        self.nav.focused_row()
    }

    /// Active Controls binding slot (`Primary` or `Secondary`).
    #[must_use]
    pub const fn binding_slot(&self) -> BindingSlot {
        self.nav.binding_slot()
    }

    /// Optional status/lock banner text displayed below the description box.
    #[must_use]
    pub fn status_notice(&self) -> Option<&str> {
        self.status_notice.as_deref()
    }

    /// Detected connected monitor count (`1..=8`).
    #[must_use]
    pub const fn monitor_count(&self) -> u8 {
        self.monitor_count
    }

    /// Active rebind listening countdown, if any.
    #[must_use]
    pub const fn listening_rebind(&self) -> Option<&RebindListenState> {
        self.listening_rebind.as_ref()
    }

    /// Current open/close transition state.
    #[must_use]
    pub const fn transition(&self) -> PanelTransition {
        self.transition
    }

    /// Records one presented frame while Options is visible.
    pub fn record_options_frame(&mut self) {
        self.options_rendered_frames = self.options_rendered_frames.saturating_add(1);
    }

    /// Total presented frames rendered while the Options overlay was visible.
    #[must_use]
    pub const fn options_rendered_frames(&self) -> u64 {
        self.options_rendered_frames
    }

    pub(crate) fn is_drawer(&self) -> bool {
        self.nav.tab() == OptionsTab::Graphics
    }

    pub(crate) fn snap_rect(&mut self, viewport: Vec2) {
        let rect = OverlayBounds::for_viewport(viewport, self.is_drawer()).panel_rect;
        self.rect_from = rect;
        self.rect_current = rect;
        self.rect_target = rect;
        self.rect_elapsed_s = RECT_LERP_DURATION_S;
    }

    pub(crate) fn set_rect_target(&mut self, viewport: Vec2, instant: bool) {
        let target = OverlayBounds::for_viewport(viewport, self.is_drawer()).panel_rect;
        if instant {
            self.rect_from = target;
            self.rect_current = target;
            self.rect_target = target;
            self.rect_elapsed_s = RECT_LERP_DURATION_S;
        } else if self.rect_target != target {
            self.rect_from = self.rect_current;
            self.rect_target = target;
            self.rect_elapsed_s = 0.0;
        }
    }

    pub(crate) fn tick_rect(&mut self, dt: f32) -> bool {
        if self.rect_elapsed_s >= RECT_LERP_DURATION_S {
            if self.rect_current != self.rect_target {
                self.rect_current = self.rect_target;
                return true;
            }
            return false;
        }
        self.rect_elapsed_s = (self.rect_elapsed_s + dt.max(0.0)).min(RECT_LERP_DURATION_S);
        let t = (self.rect_elapsed_s / RECT_LERP_DURATION_S).clamp(0.0, 1.0);
        let inv = 1.0 - t;
        let ease = 1.0 - inv * inv * inv;
        let lerp_f = |a: f32, b: f32| a + (b - a) * ease;
        self.rect_current = if t >= 1.0 {
            self.rect_target
        } else {
            OverlayRect {
                x: lerp_f(self.rect_from.x, self.rect_target.x),
                y: lerp_f(self.rect_from.y, self.rect_target.y),
                width: lerp_f(self.rect_from.width, self.rect_target.width),
                height: lerp_f(self.rect_from.height, self.rect_target.height),
            }
        };
        true
    }

    pub(crate) fn sync_from_settings(&mut self, settings: &PlayerSettings) {
        if &self.last_bindings_snapshot != settings {
            self.dirty_values = true;
            if self.last_ui_scale_pct != settings.graphics.ui_scale_pct
                || self.last_glyphs != settings.input.controller_glyphs
            {
                self.dirty_layout = true;
                if self.last_glyphs != settings.input.controller_glyphs
                    && self.nav.tab() == OptionsTab::Controls
                    && self.status_tone == StatusTone::Info
                    && let Some(hint) = tab_hint(OptionsTab::Controls, settings)
                {
                    self.set_status(StatusTone::Info, hint);
                }
                self.last_ui_scale_pct = settings.graphics.ui_scale_pct;
                self.last_glyphs = settings.input.controller_glyphs;
            }
            self.last_bindings_snapshot = settings.clone();
        }
    }
}

fn tab_hint(tab: OptionsTab, settings: &PlayerSettings) -> Option<String> {
    (tab == OptionsTab::Controls).then(|| {
        format!(
            "Controller prompts: {:?} (Left/Right selects Primary or Secondary slot)",
            settings.input.controller_glyphs
        )
    })
}

#[cfg(test)]
mod tests;
