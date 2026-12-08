//! Pure state machine, context-aware entry filtering, and Controls Legend
//! formatter for the unified Pause / System Drawer (`pause_ui.rs`).

use psiv_data::settings::{BindingSlot, ControllerGlyphs, KNOWN_INPUT_ACTIONS, PlayerSettings};
use psiv_runtime::TitlePhase;

use crate::options_model::{action_display_name, format_binding_slot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PauseItem {
    Resume,
    Options,
    Mods,
    ControlsLegend,
    Screenshot,
    ReturnToTitle,
    Quit,
}

impl PauseItem {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Resume => "Resume Game",
            Self::Options => "Options...",
            Self::Mods => "Mods...",
            Self::ControlsLegend => "Controls Legend",
            Self::Screenshot => "Save Screenshot",
            Self::ReturnToTitle => "Return to Title",
            Self::Quit => "Quit to Desktop",
        }
    }

    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::Resume => "Close this menu and resume where you left off.",
            Self::Options => "Customize graphics, CRT shaders, audio mix, turbo, and controls.",
            Self::Mods => "Inspect, enable/disable, or reorder installed community mods.",
            Self::ControlsLegend => "View your active keyboard and controller action bindings.",
            Self::Screenshot => "Save a PNG capture of the game screen to your screenshots folder.",
            Self::ReturnToTitle => "Exit the current session and return to the title screen.",
            Self::Quit => "Close Phantasy Star IV and exit to desktop.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PauseView {
    Menu,
    ControlsLegend,
    ConfirmReturnToTitle,
}

/// Returns Pause menu items appropriate for Title (`ReturnToTitle` omitted) vs in-game.
pub(crate) fn pause_items(on_title: bool) -> Vec<PauseItem> {
    if on_title {
        vec![
            PauseItem::Resume,
            PauseItem::Options,
            PauseItem::Mods,
            PauseItem::ControlsLegend,
            PauseItem::Screenshot,
            PauseItem::Quit,
        ]
    } else {
        vec![
            PauseItem::Resume,
            PauseItem::Options,
            PauseItem::Mods,
            PauseItem::ControlsLegend,
            PauseItem::Screenshot,
            PauseItem::ReturnToTitle,
            PauseItem::Quit,
        ]
    }
}

/// Returns whether pressing `Esc` may open the Pause drawer without interfering
/// with cartridge cancel actions on Title slot/sound menus or in-game menus.
pub(crate) const fn can_escape_open_pause(
    on_title: bool,
    title_phase: Option<TitlePhase>,
    free_field: bool,
) -> bool {
    if on_title {
        matches!(
            title_phase,
            Some(TitlePhase::Sega | TitlePhase::Reveal | TitlePhase::PressStart | TitlePhase::Menu)
        )
    } else {
        free_field
    }
}

/// Stateful navigation and sub-view cursor for [`super::PauseDrawer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PauseMenuState {
    pub(crate) view: PauseView,
    pub(crate) on_title: bool,
    pub(crate) selected: usize,
    pub(crate) confirm_selected: usize,
}

impl Default for PauseMenuState {
    fn default() -> Self {
        Self::new()
    }
}

impl PauseMenuState {
    pub(crate) const fn new() -> Self {
        Self {
            view: PauseView::Menu,
            on_title: false,
            selected: 0,
            confirm_selected: 0,
        }
    }

    pub(crate) fn open(&mut self, on_title: bool) {
        self.view = PauseView::Menu;
        self.on_title = on_title;
        self.selected = 0;
        self.confirm_selected = 0;
    }

    pub(crate) fn items(&self) -> Vec<PauseItem> {
        pause_items(self.on_title)
    }

    pub(crate) fn selected_item(&self) -> PauseItem {
        let items = self.items();
        items
            .get(self.selected)
            .copied()
            .unwrap_or(PauseItem::Resume)
    }

    pub(crate) fn move_selection(&mut self, delta: i32) -> bool {
        if delta == 0 {
            return false;
        }
        match self.view {
            PauseView::Menu => {
                let len = self.items().len() as isize;
                let cur = self.selected.min(self.items().len().saturating_sub(1)) as isize;
                let next = (cur + delta.signum() as isize).rem_euclid(len) as usize;
                let changed = next != self.selected;
                self.selected = next;
                changed
            }
            PauseView::ConfirmReturnToTitle => {
                let next = 1 - self.confirm_selected.min(1);
                self.confirm_selected = next;
                true
            }
            PauseView::ControlsLegend => false,
        }
    }

    pub(crate) fn set_selected(&mut self, idx: usize) {
        let max = self.items().len().saturating_sub(1);
        self.selected = idx.min(max);
    }

    pub(crate) fn enter_legend(&mut self) {
        self.view = PauseView::ControlsLegend;
    }

    pub(crate) fn enter_confirm_title(&mut self) {
        self.view = PauseView::ConfirmReturnToTitle;
        self.confirm_selected = 0;
    }

    pub(crate) fn back_to_menu(&mut self) {
        self.view = PauseView::Menu;
        self.confirm_selected = 0;
    }
}

/// Returns whether a joypad button is pressed on any connected device,
/// falling back to device `0` when no joypads are enumerated (for example
/// synthetic input events in headless runs).
pub(crate) fn any_joypad_pressed(
    connected_devices: impl IntoIterator<Item = i32>,
    mut is_pressed: impl FnMut(i32) -> bool,
) -> bool {
    let mut saw_any = false;
    for dev in connected_devices {
        saw_any = true;
        if is_pressed(dev) {
            return true;
        }
    }
    !saw_any && is_pressed(0)
}

/// Formats active action bindings and desktop shell hotkeys for the read-only Controls Legend.
pub(crate) fn format_controls_legend(
    settings: &PlayerSettings,
    glyphs: ControllerGlyphs,
) -> Vec<(String, String)> {
    let mut resolved = settings.clone();
    resolved.input.controller_glyphs = glyphs;
    let mut rows = Vec::with_capacity(KNOWN_INPUT_ACTIONS.len() + 2);
    for &action in KNOWN_INPUT_ACTIONS {
        let p = format_binding_slot(&resolved, action, BindingSlot::Primary);
        let s = format_binding_slot(&resolved, action, BindingSlot::Secondary);
        let combined = if s == "—" {
            p
        } else {
            format!("{p}  ·  {s}")
        };
        rows.push((action_display_name(action).to_owned(), combined));
    }
    rows.push((
        "Pause / System".to_owned(),
        "Esc / F10  ·  [Guide]".to_owned(),
    ));
    rows.push(("Save Screenshot".to_owned(), "F12".to_owned()));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_items_omit_return_to_title_on_title_screen_and_wrap_selection() {
        let title_items = pause_items(true);
        assert!(!title_items.contains(&PauseItem::ReturnToTitle));
        assert_eq!(title_items.first(), Some(&PauseItem::Resume));
        assert_eq!(title_items.last(), Some(&PauseItem::Quit));

        let game_items = pause_items(false);
        assert!(game_items.contains(&PauseItem::ReturnToTitle));

        let mut state = PauseMenuState::new();
        state.open(true);
        assert_eq!(state.selected_item(), PauseItem::Resume);
        assert!(state.move_selection(-1));
        assert_eq!(state.selected_item(), PauseItem::Quit);
        assert!(state.move_selection(1));
        assert_eq!(state.selected_item(), PauseItem::Resume);

        state.enter_confirm_title();
        assert_eq!(state.confirm_selected, 0);
        assert!(state.move_selection(1));
        assert_eq!(state.confirm_selected, 1);
        state.back_to_menu();
        assert_eq!(state.view, PauseView::Menu);
    }

    #[test]
    fn escape_pause_gate_preserves_retail_cancel_on_slots_and_submenus() {
        assert!(can_escape_open_pause(true, Some(TitlePhase::Sega), false));
        assert!(can_escape_open_pause(true, Some(TitlePhase::Menu), false));
        assert!(!can_escape_open_pause(true, Some(TitlePhase::Slots), false));
        assert!(!can_escape_open_pause(
            true,
            Some(TitlePhase::SoundTest),
            false
        ));
        assert!(can_escape_open_pause(false, None, true));
        assert!(!can_escape_open_pause(false, None, false));
    }

    #[test]
    fn controls_legend_lists_every_action_and_shell_hotkeys() {
        let s = PlayerSettings::default();
        let legend = format_controls_legend(&s, ControllerGlyphs::PlayStation);
        assert_eq!(legend.len(), KNOWN_INPUT_ACTIONS.len() + 2);
        assert!(
            legend
                .iter()
                .any(|(k, v)| k == "Confirm / C Button" && v.contains("[Cross]"))
        );
        assert!(
            legend
                .iter()
                .any(|(k, v)| k == "Save Screenshot" && v == "F12")
        );
    }

    #[test]
    fn any_joypad_pressed_detects_nonzero_connected_devices_and_empty_fallback() {
        assert!(any_joypad_pressed([1], |dev| dev == 1));
        assert!(any_joypad_pressed([1, 3], |dev| dev == 3));
        assert!(!any_joypad_pressed([1, 3], |_| false));
        assert!(any_joypad_pressed([], |dev| dev == 0));
        assert!(!any_joypad_pressed([], |_| false));
    }
}
