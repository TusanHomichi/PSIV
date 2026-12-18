//! Input capture, gamepad navigation, live deadzone polling, and `Field`
//! live-settings bridge for `OptionsOverlay`.

use godot::classes::{
    Input, InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey,
};
use godot::global::{JoyAxis, JoyButton, Key};
use godot::obj::{EngineEnum, Singleton};
use godot::prelude::*;
use psiv_data::settings::{BattleRngMode as DataBattleRngMode, ControllerGlyphs, JoyAxisBinding};

use crate::Field;
use crate::input_remap::{
    active_controller_glyphs, record_joypad_input, record_keyboard_input, sync_input_map,
};
use crate::shell_hud::effective_audio_muted;
use crate::shell_ui::{PromptAction, ToastTone, UiChime, joy_button_prompt_action};
use crate::viewport;
use psiv_shell::options_model::{RowControl, action_display_name};

use super::rebind::{
    CapturedInput, RebindCaptureDecision, apply_rebind_with_swap, classify_rebind_joy_button,
    classify_rebind_key, clear_secondary_slot, stick_magnitude,
};
use super::rows::RowUiAction;
use super::{OptionsOverlay, UiAction};

/// Semantic navigation action produced by a joypad button press in Options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JoyNavAction {
    Close,
    Confirm,
    ResetRow,
    ClearSecondary,
    PrevTab,
    NextTab,
    MoveVertical(i8),
    MoveHorizontal(i8),
}

/// Pure joypad button -> Options navigation mapper.
///
/// `JoyButton::START` closes the Options overlay cleanly rather than wiping
/// the active tab without confirmation.
pub(crate) fn joy_button_nav_action(
    glyphs: ControllerGlyphs,
    btn: JoyButton,
) -> Option<JoyNavAction> {
    if let Some(action) = joy_button_prompt_action(glyphs, btn) {
        return match action {
            PromptAction::Cancel => Some(JoyNavAction::Close),
            PromptAction::Confirm => Some(JoyNavAction::Confirm),
            PromptAction::Reset => Some(JoyNavAction::ResetRow),
            PromptAction::Clear => Some(JoyNavAction::ClearSecondary),
            _ => None,
        };
    }
    match btn {
        JoyButton::LEFT_SHOULDER => Some(JoyNavAction::PrevTab),
        JoyButton::RIGHT_SHOULDER => Some(JoyNavAction::NextTab),
        JoyButton::START => Some(JoyNavAction::Close),
        JoyButton::DPAD_UP => Some(JoyNavAction::MoveVertical(-1)),
        JoyButton::DPAD_DOWN => Some(JoyNavAction::MoveVertical(1)),
        JoyButton::DPAD_LEFT => Some(JoyNavAction::MoveHorizontal(-1)),
        JoyButton::DPAD_RIGHT => Some(JoyNavAction::MoveHorizontal(1)),
        _ => None,
    }
}

impl OptionsOverlay {
    pub(super) fn finish_rebind_input(&mut self, event: &Gd<InputEvent>) -> bool {
        let Some(listen) = self.listening_rebind.clone() else {
            return false;
        };
        let decision = if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            if !key_ev.is_pressed() || key_ev.is_echo() {
                return true;
            }
            record_keyboard_input();
            self.sync_active_glyphs();
            let code = if key_ev.get_physical_keycode() != Key::NONE {
                key_ev.get_physical_keycode()
            } else {
                key_ev.get_keycode()
            };
            classify_rebind_key(code)
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            if !btn_ev.is_pressed() {
                return true;
            }
            record_joypad_input();
            self.sync_active_glyphs();
            classify_rebind_joy_button(btn_ev.get_button_index())
        } else if let Ok(axis_ev) = event.clone().try_cast::<InputEventJoypadMotion>() {
            let val = axis_ev.get_axis_value();
            if val.abs() < 0.65 {
                return false;
            }
            record_joypad_input();
            self.sync_active_glyphs();
            u8::try_from(axis_ev.get_axis().ord()).ok().map_or(
                RebindCaptureDecision::Ignore,
                |axis| {
                    RebindCaptureDecision::Bind(CapturedInput::JoyAxis(JoyAxisBinding {
                        axis,
                        positive: val > 0.0,
                    }))
                },
            )
        } else {
            return false;
        };

        let input_tok = match decision {
            RebindCaptureDecision::Cancel => {
                self.cancel_rebind("Rebind cancelled.");
                return true;
            }
            RebindCaptureDecision::Ignore => return true,
            RebindCaptureDecision::Bind(tok) => tok,
        };
        let glyphs = active_controller_glyphs(self.settings.input.controller_glyphs);
        let outcome = apply_rebind_with_swap(
            &mut self.settings.input.bindings,
            &listen.action,
            listen.slot,
            input_tok,
            glyphs,
        );
        self.listening_rebind = None;
        self.rebind_cooldown_s = 0.15;
        self.dirty.any = true;
        self.set_status(&outcome.status_text);
        if let Some(toast) = outcome.toast {
            self.pending_toast = Some((ToastTone::Info, toast.title, toast.detail));
        }
        self.queue_chime(UiChime::Confirm, false);
        self.sync_in_place();
        true
    }

    fn clear_focused_secondary_binding(&mut self) {
        let focused = self.nav.focused_row();
        let Some(RowControl::Binding { action }) =
            self.current_rows.get(focused).map(|r| r.control)
        else {
            return;
        };
        if clear_secondary_slot(&mut self.settings.input.bindings, action) {
            self.dirty.any = true;
            let name = action_display_name(action);
            self.set_status(&format!("Cleared Secondary binding for {name}."));
            self.queue_chime(UiChime::Confirm, false);
            self.sync_in_place();
        } else {
            self.set_status("No Secondary binding to clear.");
            self.queue_chime(UiChime::Move, true);
        }
    }

    pub(super) fn move_vertical_and_sync(&mut self, delta: i32, wrap: bool) {
        if self.nav.move_vertical(delta, self.current_rows.len(), wrap) {
            self.sync_in_place();
            self.sync_focused_description_and_scroll();
            self.queue_chime(UiChime::Move, true);
        }
    }

    pub(super) fn handle_nav_input(&mut self, event: &Gd<InputEvent>) -> bool {
        if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            self.handle_key_nav(&key_ev)
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            self.handle_joy_button_nav(&btn_ev)
        } else if let Ok(axis_ev) = event.clone().try_cast::<InputEventJoypadMotion>() {
            self.handle_joy_motion_nav(&axis_ev)
        } else {
            false
        }
    }

    pub(super) fn poll_deadzone_meter(&mut self) {
        let Some(meter) = self.deadzone_meter.as_mut() else {
            return;
        };
        let input = Input::singleton();
        let pads = input.get_connected_joypads();
        let connected = !pads.is_empty();
        let mut mag = 0.0_f32;
        for i in 0..pads.len() {
            let dev = pads.at(i) as i32;
            let x = input.get_joy_axis(dev, JoyAxis::LEFT_X);
            let y = input.get_joy_axis(dev, JoyAxis::LEFT_Y);
            mag = mag.max(stick_magnitude(x, y));
        }
        meter.update(mag, self.settings.input.deadzone_pct, connected);
    }

    pub(super) fn handle_key_nav(&mut self, key_ev: &Gd<InputEventKey>) -> bool {
        let code = key_ev.get_keycode();
        if !key_ev.is_pressed() {
            match code {
                Key::UP | Key::W | Key::DOWN | Key::S => self.repeater.set_vertical(0),
                Key::LEFT | Key::A | Key::RIGHT | Key::D => self.repeater.set_horizontal(0),
                _ => {}
            }
            return false;
        }
        if !key_ev.is_echo() {
            record_keyboard_input();
            self.sync_active_glyphs();
        }
        if key_ev.is_echo() || self.rebind_cooldown_s > 0.0 {
            return matches!(
                code,
                Key::UP
                    | Key::W
                    | Key::DOWN
                    | Key::S
                    | Key::LEFT
                    | Key::A
                    | Key::RIGHT
                    | Key::D
                    | Key::ENTER
                    | Key::KP_ENTER
                    | Key::SPACE
            );
        }
        match code {
            Key::ESCAPE => self.close_with_cancel_chime(),
            Key::TAB => {
                let next = if key_ev.is_shift_pressed() {
                    self.nav.tab().prev()
                } else {
                    self.nav.tab().next()
                };
                self.switch_tab(next);
            }
            Key::PAGEUP => self.switch_tab(self.nav.tab().prev()),
            Key::PAGEDOWN => self.switch_tab(self.nav.tab().next()),
            Key::UP | Key::W => {
                self.repeater.set_vertical(-1);
                self.move_vertical_and_sync(-1, true);
            }
            Key::DOWN | Key::S => {
                self.repeater.set_vertical(1);
                self.move_vertical_and_sync(1, true);
            }
            Key::LEFT | Key::A => {
                self.repeater.set_horizontal(-1);
                self.apply_step_or_activate(self.nav.focused_row(), -1, false);
            }
            Key::RIGHT | Key::D => {
                self.repeater.set_horizontal(1);
                self.apply_step_or_activate(self.nav.focused_row(), 1, false);
            }
            Key::ENTER | Key::KP_ENTER | Key::SPACE => {
                self.apply_step_or_activate(self.nav.focused_row(), 0, false);
            }
            Key::R => {
                let focused = self.nav.focused_row();
                self.queue_action(UiAction::Row(RowUiAction::ResetRow(focused)));
            }
            Key::BACKSPACE | Key::DELETE => self.clear_focused_secondary_binding(),
            _ => return false,
        }
        true
    }

    pub(super) fn handle_joy_button_nav(&mut self, btn_ev: &Gd<InputEventJoypadButton>) -> bool {
        let btn = btn_ev.get_button_index();
        if !btn_ev.is_pressed() {
            match btn {
                JoyButton::DPAD_UP | JoyButton::DPAD_DOWN => self.repeater.set_vertical(0),
                JoyButton::DPAD_LEFT | JoyButton::DPAD_RIGHT => self.repeater.set_horizontal(0),
                _ => {}
            }
            return false;
        }
        record_joypad_input();
        self.sync_active_glyphs();
        if self.rebind_cooldown_s > 0.0 {
            return true;
        }
        let glyphs = active_controller_glyphs(self.settings.input.controller_glyphs);
        let Some(action) = joy_button_nav_action(glyphs, btn) else {
            return false;
        };
        match action {
            JoyNavAction::Close => self.close_with_cancel_chime(),
            JoyNavAction::Confirm => {
                self.apply_step_or_activate(self.nav.focused_row(), 0, false);
            }
            JoyNavAction::ResetRow => {
                let focused = self.nav.focused_row();
                self.queue_action(UiAction::Row(RowUiAction::ResetRow(focused)));
            }
            JoyNavAction::ClearSecondary => self.clear_focused_secondary_binding(),
            JoyNavAction::PrevTab => self.switch_tab(self.nav.tab().prev()),
            JoyNavAction::NextTab => self.switch_tab(self.nav.tab().next()),
            JoyNavAction::MoveVertical(dir) => {
                self.repeater.set_vertical(dir);
                self.move_vertical_and_sync(i32::from(dir), true);
            }
            JoyNavAction::MoveHorizontal(dir) => {
                self.repeater.set_horizontal(dir);
                self.apply_step_or_activate(self.nav.focused_row(), i32::from(dir), false);
            }
        }
        true
    }

    pub(super) fn handle_joy_motion_nav(&mut self, axis_ev: &Gd<InputEventJoypadMotion>) -> bool {
        let axis = axis_ev.get_axis();
        if axis != JoyAxis::LEFT_X && axis != JoyAxis::LEFT_Y {
            return false;
        }
        let dev = axis_ev.get_device();
        let input = Input::singleton();
        let lx = input.get_joy_axis(dev, JoyAxis::LEFT_X);
        let ly = input.get_joy_axis(dev, JoyAxis::LEFT_Y);
        let (dx_opt, dy_opt) = self.stick.update(lx, ly);
        if dx_opt.is_some_and(|d| d != 0) || dy_opt.is_some_and(|d| d != 0) {
            record_joypad_input();
            self.sync_active_glyphs();
        }
        if self.rebind_cooldown_s > 0.0 {
            return false;
        }
        let mut handled = false;
        if let Some(dy) = dy_opt {
            self.repeater.set_vertical(dy);
            if dy != 0 {
                self.move_vertical_and_sync(i32::from(dy), true);
            }
            handled = true;
        }
        if let Some(dx) = dx_opt {
            self.repeater.set_horizontal(dx);
            if dx != 0 {
                self.apply_step_or_activate(self.nav.focused_row(), i32::from(dx), false);
            }
            handled = true;
        }
        handled
    }
}

impl Field {
    /// Tells the player what loading `settings.json` found (a migration, a
    /// damaged file set aside) and, while saving is locked or failing, why.
    pub(crate) fn announce_settings_status(&mut self) {
        if let Some(notice) = self.settings_store.load_notice() {
            godot_warn!("settings: {notice}");
            self.show_toast(ToastTone::Info, "Settings", &notice);
        }
        if let Some(note) = self.settings_store.status_note() {
            godot_warn!("settings: {note}");
            self.show_toast(ToastTone::Warning, "Settings Not Saved", &note);
        }
    }

    pub(crate) fn core_battle_rng(&self) -> psiv_core::BattleRngMode {
        let gp = &self.settings_store.settings().gameplay;
        match gp.battle_rng_mode {
            DataBattleRngMode::RetailFeel => psiv_core::BattleRngMode::RetailFeel,
            DataBattleRngMode::Fair => psiv_core::BattleRngMode::Fair,
            DataBattleRngMode::Seeded => psiv_core::BattleRngMode::Seeded(gp.battle_rng_seed),
        }
    }

    pub(crate) fn apply_live_settings(&mut self, window_changed: bool, window_size_changed: bool) {
        let neutral = self.settings_store.is_verification_neutral();
        let settings = self.settings_store.settings().clone();
        let ui_scale_pct = if neutral {
            100
        } else {
            settings.graphics.ui_scale_pct
        };
        if let Some(toast) = self.toast_layer.as_mut() {
            let mut layer = toast.bind_mut();
            layer.set_suppressed(neutral);
            layer.set_ui_scale_pct(ui_scale_pct);
        }
        if let Some(hud) = self.shell_hud.as_mut() {
            hud.bind_mut().set_ui_scale_pct(ui_scale_pct);
        }
        if let Some(pause) = self.pause_ui.as_mut() {
            pause.bind_mut().set_ui_scale_pct(ui_scale_pct);
        }
        if let Some(opts) = self.options_ui.as_mut() {
            opts.bind_mut().sync_ui_scale(ui_scale_pct);
        }
        if let Some(mods) = self.title_mods.as_mut() {
            mods.bind_mut().set_ui_scale_pct(ui_scale_pct);
        }
        if window_changed && !neutral {
            viewport::apply_window_and_vsync(&settings.graphics, window_size_changed);
        }
        self.sync_viewport();
        if let Some(pp) = self.post_process.as_mut() {
            pp.bind_mut().apply(&settings.graphics, neutral);
        }
        // The viewport has refreshed the covers. Also redraw the stage
        // flash under the new options without advancing the simulation.
        self.sync_stage_plane_now();
        if let Some(audio) = self.audio.as_mut() {
            audio.apply_settings(&settings.audio);
            audio.set_unfocus_muted(effective_audio_muted(
                false,
                self.shell_state.window_unfocused,
                settings.audio.mute_on_unfocus,
                neutral,
            ));
        }
        let rng = self.core_battle_rng();
        if let Some(session) = self.session.as_mut()
            && session.battle_rng_mode() != rng
        {
            session.set_battle_rng(rng);
        }
        sync_input_map(&settings.input, neutral);
    }

    /// Returns true while the Options menu is open and owns the frame.
    pub(crate) fn poll_options_and_apply(&mut self) -> bool {
        let listening = self
            .options_ui
            .as_ref()
            .is_some_and(|ui| ui.bind().is_listening());
        let down = Input::singleton().is_action_pressed("psiv_options");
        let edge = down && !self.options_key_down;
        self.options_key_down = down;
        let pressed = if !listening && !self.title_mods_modal_open() && !self.pause_drawer_open() {
            edge
        } else {
            false
        };

        let mut toggled_closed_chime = None;
        if pressed && let Some(ui) = self.options_ui.as_mut() {
            let next_open = !ui.bind().is_open();
            let snapshot = self.settings_store.settings().clone();
            ui.bind_mut().set_open(next_open, &snapshot);
            if !next_open {
                toggled_closed_chime = Some(UiChime::Cancel);
            }
        }

        let dirty = self
            .options_ui
            .as_mut()
            .and_then(|ui| ui.bind_mut().take_dirty());
        if let Some((flags, updated)) = dirty {
            if let Err(err) = self.settings_store.replace_game(updated) {
                godot_warn!("settings save failed: {err}");
                self.show_toast(ToastTone::Warning, "Settings Not Saved", &err);
            }
            self.apply_live_settings(flags.window, flags.window_size);
        }

        let toast_req = self
            .options_ui
            .as_mut()
            .and_then(|ui| ui.bind_mut().take_pending_toast());
        if let Some((tone, title, detail)) = toast_req {
            self.show_toast(tone, &title, &detail);
        }

        let chime = self
            .options_ui
            .as_mut()
            .and_then(|ui| ui.bind_mut().take_pending_chime())
            .or(toggled_closed_chime);
        if let Some(chime) = chime
            && !self.settings_store.is_verification_neutral()
            && let Some(audio) = self.audio.as_mut()
        {
            audio.play_ui_chime(chime);
        }

        self.options_ui
            .as_ref()
            .is_some_and(|ui| ui.bind().is_open())
    }

    pub(crate) fn turbo_steps(&self) -> usize {
        if self.settings_store.is_verification_neutral() {
            return 1;
        }
        if self.session.as_ref().is_some_and(|s| s.title().is_some()) {
            return 1;
        }
        if self
            .options_ui
            .as_ref()
            .is_some_and(|ui| ui.bind().is_open())
        {
            return 1;
        }
        let gp = &self.settings_store.settings().gameplay;
        let held = Input::singleton().is_action_pressed("psiv_turbo");
        if gp.always_turbo || held {
            usize::from(gp.turbo_multiplier.clamp(2, 4))
        } else {
            1
        }
    }
}
