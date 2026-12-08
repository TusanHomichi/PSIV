//! Input capture, gamepad navigation, live deadzone polling, and `Field`
//! live-settings bridge for `OptionsOverlay`.

use godot::classes::{
    Input, InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey,
};
use godot::global::{JoyAxis, JoyButton, Key};
use godot::obj::{EngineEnum, Singleton};
use godot::prelude::*;
use psiv_data::settings::{BattleRngMode as DataBattleRngMode, JoyAxisBinding};

use crate::Field;
use crate::input_remap::{active_controller_glyphs, key_to_name, sync_input_map};
use crate::options_model::{RowControl, action_display_name};
use crate::shell_hud::effective_audio_muted;
use crate::shell_ui::{PromptAction, ToastTone, UiChime, joy_button_prompt_action};
use crate::viewport;

use super::rebind::{CapturedInput, apply_rebind_with_swap, clear_secondary_slot, stick_magnitude};
use super::rows::RowUiAction;
use super::{OptionsOverlay, UiAction};

impl OptionsOverlay {
    pub(super) fn finish_rebind_input(&mut self, event: &Gd<InputEvent>) -> bool {
        let Some((action, slot)) = self.listening_rebind.clone() else {
            return false;
        };
        let glyphs = active_controller_glyphs(self.settings.input.controller_glyphs);
        let captured = if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            if !key_ev.is_pressed() || key_ev.is_echo() {
                return true;
            }
            let code = if key_ev.get_physical_keycode() != Key::NONE {
                key_ev.get_physical_keycode()
            } else {
                key_ev.get_keycode()
            };
            if code == Key::ESCAPE {
                self.listening_rebind = None;
                self.rebind_cooldown_s = 0.15;
                self.set_status("Rebind cancelled.");
                self.queue_chime(UiChime::Cancel, false);
                self.sync_in_place();
                return true;
            }
            key_to_name(code).map(CapturedInput::Key)
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            if !btn_ev.is_pressed() {
                return true;
            }
            u8::try_from(btn_ev.get_button_index().ord())
                .ok()
                .map(CapturedInput::JoyButton)
        } else if let Ok(axis_ev) = event.clone().try_cast::<InputEventJoypadMotion>() {
            let val = axis_ev.get_axis_value();
            if val.abs() < 0.65 {
                return false;
            }
            u8::try_from(axis_ev.get_axis().ord()).ok().map(|axis| {
                CapturedInput::JoyAxis(JoyAxisBinding {
                    axis,
                    positive: val > 0.0,
                })
            })
        } else {
            return false;
        };

        let Some(input_tok) = captured else {
            return true;
        };
        let outcome = apply_rebind_with_swap(
            &mut self.settings.input.bindings,
            &action,
            slot,
            input_tok,
            glyphs,
        );
        self.listening_rebind = None;
        self.rebind_cooldown_s = 0.15;
        self.dirty.any = true;
        self.set_status(&outcome.status_text);
        if let Some(toast) = outcome.toast {
            self.pending_toast = Some(toast);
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
        if self.rebind_cooldown_s > 0.0 {
            return true;
        }
        let glyphs = active_controller_glyphs(self.settings.input.controller_glyphs);
        if let Some(action) = joy_button_prompt_action(glyphs, btn) {
            match action {
                PromptAction::Cancel => self.close_with_cancel_chime(),
                PromptAction::Confirm => {
                    self.apply_step_or_activate(self.nav.focused_row(), 0, false);
                }
                PromptAction::Reset => {
                    let focused = self.nav.focused_row();
                    self.queue_action(UiAction::Row(RowUiAction::ResetRow(focused)));
                }
                PromptAction::Clear => self.clear_focused_secondary_binding(),
                _ => return false,
            }
            return true;
        }
        match btn {
            JoyButton::LEFT_SHOULDER => self.switch_tab(self.nav.tab().prev()),
            JoyButton::RIGHT_SHOULDER => self.switch_tab(self.nav.tab().next()),
            JoyButton::START => self.queue_action(UiAction::ResetTab),
            JoyButton::DPAD_UP => {
                self.repeater.set_vertical(-1);
                self.move_vertical_and_sync(-1, true);
            }
            JoyButton::DPAD_DOWN => {
                self.repeater.set_vertical(1);
                self.move_vertical_and_sync(1, true);
            }
            JoyButton::DPAD_LEFT => {
                self.repeater.set_horizontal(-1);
                self.apply_step_or_activate(self.nav.focused_row(), -1, false);
            }
            JoyButton::DPAD_RIGHT => {
                self.repeater.set_horizontal(1);
                self.apply_step_or_activate(self.nav.focused_row(), 1, false);
            }
            _ => return false,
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
        if let Some(toast) = self.toast_layer.as_mut() {
            toast.bind_mut().set_suppressed(neutral);
        }
        if window_changed && !neutral {
            viewport::apply_window_and_vsync(&settings.graphics, window_size_changed);
        }
        self.sync_viewport();
        if let Some(pp) = self.post_process.as_mut() {
            pp.bind_mut().apply(&settings.graphics, neutral);
        }
        if let Some(layer) = self.cutscene_layer.as_mut() {
            layer
                .bind_mut()
                .set_reduce_flashes(!neutral && settings.graphics.reduce_flashes);
        }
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
            *self.settings_store.settings_mut() = updated;
            if let Err(err) = self.settings_store.save() {
                godot_warn!("settings save failed: {err}");
                self.show_toast(ToastTone::Warning, "Settings Not Saved", &err.to_string());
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
