//! Controller-first Installed Mods modal overlay, Title Screen active-mods
//! HUD badge, and save-profile mismatch banner consuming `psiv_shell::mod_ui`.

mod input;
mod setup;
#[cfg(test)]
mod tests;
mod view;

pub(super) use input::{handle_open_mods_input, handle_title_mods_hud_input};
pub(super) use setup::install_mods_ui;

use std::path::PathBuf;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui::RelativeCursorPosition;
use psiv_data::ModSettings;
use psiv_data::settings::{ControllerGlyphs, PlayerSettings};
use psiv_runtime::TitlePhase;
use psiv_shell::install::ModSourceMode;
use psiv_shell::mod_ui::manager_state::{ManagerModel, ModsRequest};
use psiv_shell::mod_ui::{
    ModListNav, ModListView, ModTitleState, PackId, RowFocusKind, RowKey, TitleHudVisibility,
    title_hud_visibility,
};
use psiv_shell::options_nav::StickAxisState;
use psiv_shell::save_dir::SaveProfileNotice;

use super::options::StatusTone;
use super::theme::{OverlayBounds, PanelTransition, ui_scale_factor};

/// Global UI z-index for the Title Screen active-mods HUD and save-profile banner.
pub const SHELL_MODS_HUD_Z_INDEX: i32 = 90;

/// Global UI z-index for the Installed Mods modal overlay (above Pause drawer).
pub const SHELL_MODS_Z_INDEX: i32 = 210;

/// Logical pixel scroll step per discrete mouse wheel tick inside Installed Mods.
pub const MODS_ROW_SCROLL_STEP_PX: f32 = 44.0;

pub(super) const DEFAULT_VIEWPORT: Vec2 = Vec2::new(960.0, 672.0);

#[derive(Component)]
pub struct ModsHudRoot;

#[derive(Component)]
pub struct ModsHudBar;

#[derive(Component)]
pub struct ModsHudButton;

#[derive(Component)]
pub struct ModsHudButtonLabel;

#[derive(Component)]
pub struct ModsHudBanner;

#[derive(Component)]
pub struct ModsHudBannerLabel;

#[derive(Component)]
pub struct ModsNoticeContainer;

#[derive(Component)]
pub struct ModsNoticeCard;

#[derive(Component)]
pub struct ModsNoticeTitle;

#[derive(Component)]
pub struct ModsNoticeDetail;

#[derive(Component)]
pub struct ModsNoticeDismissButton;

#[derive(Component)]
pub struct ModsNoticeDismissLabel;

#[derive(Component)]
pub struct ModsOverlayRoot;

#[derive(Component)]
pub struct ModsPanel;

#[derive(Component)]
pub(crate) struct ModsHeaderDivider;

#[derive(Component)]
pub struct ModsSourceSummaryText;

#[derive(Component)]
pub struct ModsSaveProfileText;

#[derive(Component)]
pub struct ModsProblemText;

#[derive(Component)]
pub struct ModsReadOnlyText;

#[derive(Component)]
pub struct ModsRowsScroll;

#[derive(Component)]
pub struct ModsRowsList;

#[derive(Component)]
pub struct ModsStatusText;

#[derive(Component)]
pub(crate) struct ModsActionsBar;

#[derive(Component)]
pub struct ModsFooter;

#[derive(Component)]
pub struct ModsCloseLabel;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ModsScaledText(pub i32);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModsRowCard(pub usize);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModsRowMoveButton {
    pub row: usize,
    pub delta: isize,
}

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModsRowToggleButton {
    pub row: usize,
    pub target_enabled: bool,
}

#[derive(Component)]
pub struct ModsRescanButton;

#[derive(Component)]
pub struct ModsSuggestButton;

#[derive(Component)]
pub struct ModsReloadButton;

#[derive(Component)]
pub struct ModsCloseButton;

/// Read-only pointer hit-testing queries for the Mods HUD and modal overlay.
#[derive(SystemParam)]
pub(super) struct ModsInputQueries<'w, 's> {
    hud_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<ModsHudButton>>,
    notice_dismiss_buttons:
        Query<'w, 's, &'static RelativeCursorPosition, With<ModsNoticeDismissButton>>,
    row_cards: Query<'w, 's, (&'static ModsRowCard, &'static RelativeCursorPosition)>,
    move_buttons: Query<'w, 's, (&'static ModsRowMoveButton, &'static RelativeCursorPosition)>,
    toggle_buttons: Query<
        'w,
        's,
        (
            &'static ModsRowToggleButton,
            &'static RelativeCursorPosition,
        ),
    >,
    rescan_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<ModsRescanButton>>,
    suggest_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<ModsSuggestButton>>,
    reload_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<ModsReloadButton>>,
    close_buttons: Query<'w, 's, &'static RelativeCursorPosition, With<ModsCloseButton>>,
}

/// Authoritative runtime state for the Title mod HUD and Installed Mods modal.
#[derive(Resource, Debug)]
pub struct ModsState {
    title_state: ModTitleState,
    model: Option<ManagerModel>,
    cached_view: Option<ModListView>,
    nav: ModListNav,
    pub(crate) stick: StickAxisState,
    pub(crate) transition: PanelTransition,
    status_notice: Option<String>,
    pub(crate) status_tone: StatusTone,
    pending_request: Option<ModsRequest>,
    notice_dismissed: bool,
    pub(crate) scroll_y: f32,
    mods_rendered_frames: u64,
    reload_count: u64,
    pub(crate) dirty_layout: bool,
    pub(crate) layout_rebuilt_this_frame: bool,
    pub(crate) dirty_focus: bool,
    pub(crate) dirty_hud: bool,
    pub(crate) scroll_to_focused: bool,
    pub(crate) last_viewport: Vec2,
    pub(crate) last_chrome_scale: f32,
    pub(crate) last_ui_scale_pct: u8,
    pub(crate) last_glyphs: ControllerGlyphs,
    pub(crate) last_title_phase: Option<TitlePhase>,
    pub(crate) last_hud_active: bool,
}

impl ModsState {
    /// Creates an initially closed Mods overlay state aligned to `settings` and `title_state`.
    #[must_use]
    pub fn new(settings: &PlayerSettings, title_state: ModTitleState) -> Self {
        Self {
            title_state,
            model: None,
            cached_view: None,
            nav: ModListNav::default(),
            stick: StickAxisState::new(),
            transition: PanelTransition::new_closed(),
            status_notice: None,
            status_tone: StatusTone::Info,
            pending_request: None,
            notice_dismissed: false,
            scroll_y: 0.0,
            mods_rendered_frames: 0,
            reload_count: 0,
            dirty_layout: true,
            layout_rebuilt_this_frame: false,
            dirty_focus: false,
            dirty_hud: true,
            scroll_to_focused: false,
            last_viewport: DEFAULT_VIEWPORT,
            last_chrome_scale: -1.0,
            last_ui_scale_pct: settings.graphics.ui_scale_pct,
            last_glyphs: settings.input.controller_glyphs,
            last_title_phase: None,
            last_hud_active: false,
        }
    }

    /// Empty vanilla title-state placeholder used when no mod directory or overrides were mounted.
    #[must_use]
    pub fn default_title_state() -> ModTitleState {
        ModTitleState {
            source: ModSourceMode::Unconfigured,
            base_pack: PathBuf::new(),
            active: Vec::new(),
            loaded: Vec::new(),
            discovered_count: 0,
            save_notice: None,
            saved: ModSettings::default(),
            save_dir: None,
            settings_writable: false,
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

    fn refresh_view(&mut self) {
        if let Some(model) = &self.model {
            let view = model.view();
            let keys: Vec<RowKey> = view.rows.iter().map(|r| r.key.clone()).collect();
            self.nav.sync_rows(&keys);
            self.cached_view = Some(view);
        } else {
            self.nav.sync_rows(&[]);
            self.cached_view = None;
        }
        self.dirty_layout = true;
        self.dirty_focus = true;
    }

    /// Scans the active mod source and opens the Installed Mods modal overlay.
    pub fn open(
        &mut self,
        viewport: Vec2,
        ui_scale_pct: u8,
        glyphs: ControllerGlyphs,
        instant: bool,
    ) {
        self.model = Some(ManagerModel::scan(&self.title_state));
        self.stick.clear();
        self.clear_status();
        self.pending_request = None;
        self.scroll_y = 0.0;
        self.last_viewport = viewport;
        self.last_ui_scale_pct = ui_scale_pct;
        self.last_glyphs = glyphs;
        self.last_chrome_scale = -1.0;
        self.transition.set_open(true, instant);
        self.refresh_view();
        self.scroll_to_focused = true;
    }

    /// Closes the Installed Mods modal overlay with optional animated fade.
    pub fn close(&mut self, instant: bool) {
        self.stick.clear();
        self.layout_rebuilt_this_frame = false;
        self.transition.set_open(false, instant);
    }

    /// Returns `true` when the Installed Mods modal logically considers itself open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.transition.is_open()
    }

    /// Returns `true` while the Installed Mods modal remains visible (open or fading out).
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.transition.is_visible()
    }

    /// Current open/close transition state for the modal panel.
    #[must_use]
    pub const fn transition(&self) -> PanelTransition {
        self.transition
    }

    /// Records one presented frame while the Installed Mods modal is visible.
    pub fn record_mods_frame(&mut self) {
        self.mods_rendered_frames = self.mods_rendered_frames.saturating_add(1);
    }

    /// Total presented frames rendered while the Installed Mods modal was visible.
    #[must_use]
    pub const fn mods_rendered_frames(&self) -> u64 {
        self.mods_rendered_frames
    }

    /// Number of live mod reloads committed during this session.
    #[must_use]
    pub const fn reload_count(&self) -> u64 {
        self.reload_count
    }

    /// Current mod title HUD context.
    #[must_use]
    pub const fn title_state(&self) -> &ModTitleState {
        &self.title_state
    }

    /// Latest rendered view model for the open modal, if scanned.
    #[must_use]
    pub const fn cached_view(&self) -> Option<&ModListView> {
        self.cached_view.as_ref()
    }

    /// Focused row index inside [`Self::cached_view`], or `None` when the list is empty.
    #[must_use]
    pub fn selected_index(&self) -> Option<usize> {
        self.cached_view
            .as_ref()
            .filter(|view| !view.rows.is_empty())
            .map(|_| self.nav.selected_index())
    }

    /// Active status/error banner text inside the modal, if any.
    #[must_use]
    pub fn status_notice(&self) -> Option<&str> {
        self.status_notice.as_deref()
    }

    /// Semantic tone for [`Self::status_notice`].
    #[must_use]
    pub(crate) const fn status_tone(&self) -> StatusTone {
        self.status_tone
    }

    /// Whether the player dismissed the Title Screen save-profile mismatch notice.
    #[must_use]
    pub const fn notice_dismissed(&self) -> bool {
        self.notice_dismissed
    }

    /// Computes Title Screen mod HUD visibility under `title_phase` using `psiv_shell`.
    #[must_use]
    pub fn hud_visibility(&self, title_phase: Option<TitlePhase>) -> TitleHudVisibility {
        let Some(phase) = title_phase else {
            return TitleHudVisibility::default();
        };
        title_hud_visibility(
            phase,
            &self.title_state.active,
            self.title_state.discovered_count,
            &self.title_state.source,
            self.title_state.save_notice.as_ref(),
            self.notice_dismissed,
        )
    }

    /// Consumes and returns any pending prevalidated [`ModsRequest`] queued by Apply & Reload.
    pub fn take_pending_request(&mut self) -> Option<ModsRequest> {
        self.pending_request.take()
    }

    /// Replaces title/HUD state after a successful live mod reload and closes the modal.
    pub fn apply_reloaded_state(&mut self, title_state: ModTitleState, instant: bool) {
        self.title_state = title_state;
        self.notice_dismissed = false;
        self.reload_count = self.reload_count.saturating_add(1);
        self.pending_request = None;
        self.clear_status();
        self.model = None;
        self.cached_view = None;
        self.dirty_hud = true;
        self.close(instant);
    }

    /// Surfaces a live-reload error inside the open modal while keeping the player's draft intact.
    pub fn report_reload_error(&mut self, err: impl Into<String>) {
        self.pending_request = None;
        self.set_status(StatusTone::Error, err);
    }

    pub(crate) fn dismiss_save_notice(&mut self) {
        self.notice_dismissed = true;
        if let Some(SaveProfileNotice::Moved(legacy)) = &self.title_state.save_notice {
            let _ = legacy.acknowledge();
        }
        self.dirty_hud = true;
    }

    pub(crate) fn sync_from_settings(&mut self, settings: &PlayerSettings) {
        if self.last_ui_scale_pct != settings.graphics.ui_scale_pct {
            self.last_ui_scale_pct = settings.graphics.ui_scale_pct;
            self.dirty_layout = true;
            self.dirty_hud = true;
        }
        if self.last_glyphs != settings.input.controller_glyphs {
            self.last_glyphs = settings.input.controller_glyphs;
            self.dirty_layout = true;
        }
    }

    pub(crate) fn move_selection(&mut self, delta: i32) -> bool {
        let Some(view) = &self.cached_view else {
            return false;
        };
        let keys: Vec<RowKey> = view.rows.iter().map(|r| r.key.clone()).collect();
        if self.nav.move_selection(delta, &keys) {
            self.dirty_focus = true;
            self.scroll_to_focused = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn select_row(&mut self, idx: usize) -> bool {
        let Some(view) = &self.cached_view else {
            return false;
        };
        let keys: Vec<RowKey> = view.rows.iter().map(|r| r.key.clone()).collect();
        if self.nav.select_index(idx, &keys) {
            self.dirty_focus = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn rescan(&mut self) {
        let mut model = ManagerModel::scan(&self.title_state);
        if let Some(old) = self.model.take() {
            model.rebase(old.draft);
        }
        self.title_state.discovered_count = model.discovered_count();
        let count = self.title_state.discovered_count;
        self.model = Some(model);
        self.dirty_hud = true;
        self.refresh_view();
        self.scroll_to_focused = true;
        self.set_status(
            StatusTone::Info,
            format!("Rescanned mods folder ({count} mod(s))."),
        );
    }

    pub(crate) fn toggle_row(&mut self, row_idx: usize, enabled: bool) {
        let Some((id_str, valid)) = self
            .cached_view
            .as_ref()
            .and_then(|view| view.rows.get(row_idx))
            .map(|row| (row.id.clone(), row.toggle == Some(enabled)))
        else {
            return;
        };
        if !valid {
            return;
        }
        let Ok(id) = PackId::new(&id_str) else {
            return;
        };
        self.nav.track_action(&id_str, RowFocusKind::Toggle);
        if let Some(model) = self.model.as_mut() {
            model.toggle(&id, enabled);
        }
        self.refresh_view();
        self.scroll_to_focused = true;
        let verb = if enabled { "Enabled" } else { "Disabled" };
        self.set_status(
            StatusTone::Info,
            format!("{verb} `{id}` in draft. Choose Apply & Reload to validate and apply."),
        );
    }

    pub(crate) fn move_row(&mut self, row_idx: usize, delta: isize) {
        let Some((id_str, allowed)) = self
            .cached_view
            .as_ref()
            .and_then(|view| view.rows.get(row_idx))
            .map(|row| {
                let allowed = (delta < 0 && row.can_move_up) || (delta > 0 && row.can_move_down);
                (row.id.clone(), allowed)
            })
        else {
            return;
        };
        if !allowed {
            return;
        }
        let Ok(id) = PackId::new(&id_str) else {
            return;
        };
        let kind = if delta < 0 {
            RowFocusKind::MoveUp
        } else {
            RowFocusKind::MoveDown
        };
        self.nav.track_action(&id_str, kind);
        let moved = self
            .model
            .as_mut()
            .is_some_and(|model| model.move_entry(&id, delta));
        if moved {
            self.refresh_view();
            self.scroll_to_focused = true;
            self.set_status(
                StatusTone::Info,
                format!(
                    "Staged load order for `{id}`. Choose Apply & Reload to validate and apply."
                ),
            );
        }
    }

    pub(crate) fn apply_suggestion(&mut self) {
        if self
            .model
            .as_mut()
            .is_some_and(ManagerModel::apply_suggestion)
        {
            self.refresh_view();
            self.scroll_to_focused = true;
            self.set_status(
                StatusTone::Info,
                "Applied the suggested load order. Choose Apply & Reload to apply.",
            );
        }
    }

    pub(crate) fn request_apply_and_reload(&mut self) {
        let Some(model) = self.model.as_ref() else {
            return;
        };
        match model.prevalidate() {
            Ok(request) => {
                self.clear_status();
                self.pending_request = Some(request);
            }
            Err(err) => {
                self.set_status(StatusTone::Error, err.to_string());
            }
        }
    }
}

pub(super) fn mods_modal_scale(viewport: Vec2, ui_scale_pct: u8) -> f32 {
    let vw = viewport.x.max(320.0);
    let vh = viewport.y.max(240.0);
    let bounds = OverlayBounds::for_viewport(Vec2::new(vw, vh), false);
    let raw = ui_scale_factor(vh, ui_scale_pct);
    raw.min((bounds.panel_rect.width / 560.0).max(0.80))
}
