//! Live `F1` (`psiv_options`) cobalt-blue 4-tab Options overlay and live
//! settings application bridge on `Field`.

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, SizeFlags};
use godot::classes::{
    Button, CanvasLayer, CenterContainer, ColorRect, Control, HBoxContainer, ICanvasLayer, Input,
    InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, Label,
    ScrollContainer, VBoxContainer,
};
use godot::global::{HorizontalAlignment, Key};
use godot::obj::EngineEnum;
use godot::prelude::*;
use psiv_data::settings::{BattleRngMode as DataBattleRngMode, PlayerSettings};

use crate::Field;
use crate::input_remap::{
    assign_primary_joy_axis, assign_primary_joy_button, assign_primary_key, key_to_name,
    sync_input_map,
};
use crate::options_model::{OptionsTab, RowControl, RowEffect, activate_row, rows_for_tab};
use crate::pack_setup_style::{
    BORDER_STEEL, TEXT_CYAN, TEXT_GOLD, TEXT_MUTED, TEXT_WHITE, divider, psiv_compact_panel,
    psiv_window, style_button, style_compact_button, styled_label, styled_label_aligned,
};
use crate::viewport;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DirtyFlags {
    pub(crate) window: bool,
    pub(crate) window_size: bool,
    pub(crate) any: bool,
}

enum UiAction {
    SelectTab(OptionsTab),
    StepRow { row: usize, delta: i32 },
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct OptionsOverlay {
    base: Base<CanvasLayer>,
    open: bool,
    tab: OptionsTab,
    settings: PlayerSettings,
    listening_action: Option<String>,
    dirty: DirtyFlags,
    pending_action: Option<UiAction>,

    backdrop: Option<Gd<ColorRect>>,
    tabs_box: Option<Gd<HBoxContainer>>,
    rows_box: Option<Gd<VBoxContainer>>,
    status_label: Option<Gd<Label>>,
    close_button: Option<Gd<Button>>,
}

impl OptionsOverlay {
    pub(crate) fn create(settings: PlayerSettings) -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            open: false,
            tab: OptionsTab::Graphics,
            settings,
            listening_action: None,
            dirty: DirtyFlags::default(),
            pending_action: None,
            backdrop: None,
            tabs_box: None,
            rows_box: None,
            status_label: None,
            close_button: None,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn is_listening(&self) -> bool {
        self.listening_action.is_some()
    }

    pub(crate) fn set_open(&mut self, open: bool, settings: &PlayerSettings) {
        self.open = open;
        self.listening_action = None;
        if open {
            self.settings = settings.clone();
            self.rebuild();
            if let Some(close) = self.close_button.as_mut() {
                close.grab_focus();
            }
        }
        if let Some(backdrop) = self.backdrop.as_mut() {
            backdrop.set_visible(open);
        }
        self.set_status("");
    }

    pub(crate) fn take_dirty(&mut self) -> Option<(DirtyFlags, PlayerSettings)> {
        if !self.dirty.any {
            return None;
        }
        let flags = self.dirty;
        self.dirty = DirtyFlags::default();
        Some((flags, self.settings.clone()))
    }

    fn queue_action(&mut self, action: UiAction) {
        self.pending_action = Some(action);
    }

    fn close(&mut self) {
        self.open = false;
        self.listening_action = None;
        if let Some(backdrop) = self.backdrop.as_mut() {
            backdrop.set_visible(false);
        }
        self.set_status("");
    }

    fn set_status(&mut self, text: &str) {
        if let Some(label) = self.status_label.as_mut() {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }

    fn handle_effect(&mut self, effect: RowEffect) {
        match effect {
            RowEffect::GraphicsChanged
            | RowEffect::AudioChanged
            | RowEffect::GameplayChanged
            | RowEffect::InputChanged => {
                self.dirty.any = true;
            }
            RowEffect::WindowLayoutChanged => {
                self.dirty.any = true;
                self.dirty.window = true;
                self.dirty.window_size = true;
            }
            RowEffect::VsyncChanged => {
                self.dirty.any = true;
                self.dirty.window = true;
            }
            RowEffect::StartRebind(action) => {
                self.set_status(&format!(
                    "Press any key or controller button for `{action}` (Esc cancels)..."
                ));
                self.listening_action = Some(action);
                return;
            }
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let owner = self.to_gd();
        if let Some(tabs) = self.tabs_box.as_mut() {
            clear_children(tabs.upcast_mut::<godot::classes::Node>());
            for &tab in OptionsTab::ALL {
                let mut btn = Button::new_alloc();
                let marker = if tab == self.tab { "> " } else { "" };
                btn.set_text(&format!("{marker}{}", tab.label()));
                style_compact_button(&mut btn);
                if tab == self.tab {
                    btn.add_theme_color_override("font_color", TEXT_GOLD);
                }
                let mut owner_clone = owner.clone();
                btn.signals().pressed().connect(move || {
                    owner_clone
                        .bind_mut()
                        .queue_action(UiAction::SelectTab(tab));
                });
                tabs.add_child(&btn);
            }
        }

        if let Some(rows_box) = self.rows_box.as_mut() {
            clear_children(rows_box.upcast_mut::<godot::classes::Node>());
            let rows = rows_for_tab(&self.settings, self.tab);
            for (idx, row) in rows.into_iter().enumerate() {
                let mut hbox = HBoxContainer::new_alloc();
                hbox.set_h_size_flags(SizeFlags::EXPAND_FILL);
                hbox.add_theme_constant_override("separation", 10);

                let mut label = styled_label_aligned(
                    &row.label,
                    15,
                    TEXT_WHITE,
                    false,
                    HorizontalAlignment::LEFT,
                );
                label.set_h_size_flags(SizeFlags::EXPAND_FILL);
                hbox.add_child(&label);

                let value_label = styled_label_aligned(
                    &row.value,
                    15,
                    TEXT_CYAN,
                    false,
                    HorizontalAlignment::RIGHT,
                );
                hbox.add_child(&value_label);

                match row.control {
                    RowControl::Step => {
                        let mut minus = Button::new_alloc();
                        minus.set_text("<");
                        style_compact_button(&mut minus);
                        let mut owner_m = owner.clone();
                        minus.signals().pressed().connect(move || {
                            owner_m.bind_mut().queue_action(UiAction::StepRow {
                                row: idx,
                                delta: -1,
                            });
                        });
                        hbox.add_child(&minus);

                        let mut plus = Button::new_alloc();
                        plus.set_text(">");
                        style_compact_button(&mut plus);
                        let mut owner_p = owner.clone();
                        plus.signals().pressed().connect(move || {
                            owner_p
                                .bind_mut()
                                .queue_action(UiAction::StepRow { row: idx, delta: 1 });
                        });
                        hbox.add_child(&plus);
                    }
                    RowControl::ActionTrigger => {
                        let mut pick = Button::new_alloc();
                        pick.set_text("Select");
                        style_compact_button(&mut pick);
                        let mut owner_p = owner.clone();
                        pick.signals().pressed().connect(move || {
                            owner_p
                                .bind_mut()
                                .queue_action(UiAction::StepRow { row: idx, delta: 0 });
                        });
                        hbox.add_child(&pick);
                    }
                }

                let panel = psiv_compact_panel(&hbox, 12.0, 6.0, BORDER_STEEL);
                rows_box.add_child(&panel);
            }
        }
    }

    fn finish_rebind_input(&mut self, event: &Gd<InputEvent>) -> bool {
        let Some(action) = self.listening_action.clone() else {
            return false;
        };
        if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            if !key_ev.is_pressed() || key_ev.is_echo() {
                return true;
            }
            let code = if key_ev.get_physical_keycode() != Key::NONE {
                key_ev.get_physical_keycode()
            } else {
                key_ev.get_keycode()
            };
            if code == Key::ESCAPE {
                self.listening_action = None;
                self.set_status("Rebind cancelled.");
                return true;
            }
            if let Some(name) = key_to_name(code) {
                let entry = self
                    .settings
                    .input
                    .bindings
                    .entry(action.clone())
                    .or_default();
                assign_primary_key(entry, name.clone());
                self.listening_action = None;
                self.set_status(&format!("Bound `{action}` primary key to `{name}`."));
                self.dirty.any = true;
                self.rebuild();
                return true;
            }
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            if !btn_ev.is_pressed() {
                return true;
            }
            let ord = btn_ev.get_button_index().ord();
            if let Ok(btn) = u8::try_from(ord) {
                let entry = self
                    .settings
                    .input
                    .bindings
                    .entry(action.clone())
                    .or_default();
                assign_primary_joy_button(entry, btn);
                self.listening_action = None;
                self.set_status(&format!("Bound `{action}` controller button {btn}."));
                self.dirty.any = true;
                self.rebuild();
                return true;
            }
        } else if let Ok(axis_ev) = event.clone().try_cast::<InputEventJoypadMotion>() {
            let val = axis_ev.get_axis_value();
            if val.abs() >= 0.65
                && let Ok(axis) = u8::try_from(axis_ev.get_axis().ord())
            {
                let entry = self
                    .settings
                    .input
                    .bindings
                    .entry(action.clone())
                    .or_default();
                assign_primary_joy_axis(entry, axis, val > 0.0);
                self.listening_action = None;
                self.set_status(&format!("Bound `{action}` controller axis {axis}."));
                self.dirty.any = true;
                self.rebuild();
                return true;
            }
        }
        true
    }
}

fn clear_children(node: &mut godot::classes::Node) {
    let count = node.get_child_count();
    for idx in (0..count).rev() {
        if let Some(mut child) = node.get_child(idx) {
            node.remove_child(&child);
            child.queue_free();
        }
    }
}

#[godot_api]
impl ICanvasLayer for OptionsOverlay {
    fn ready(&mut self) {
        self.base_mut().set_layer(110);

        let mut backdrop = ColorRect::new_alloc();
        backdrop.set_anchors_preset(LayoutPreset::FULL_RECT);
        backdrop.set_color(Color::from_rgba(0.0, 0.02, 0.08, 0.80));
        backdrop.set_visible(false);

        let mut center = CenterContainer::new_alloc();
        center.set_anchors_preset(LayoutPreset::FULL_RECT);

        let mut col = VBoxContainer::new_alloc();
        col.set_custom_minimum_size(Vector2::new(760.0, 0.0));
        col.add_theme_constant_override("separation", 12);
        col.add_child(&styled_label("OPTIONS  [F1]", 22, TEXT_GOLD, false));
        col.add_child(&divider());

        let mut tabs_box = HBoxContainer::new_alloc();
        tabs_box.set_alignment(AlignmentMode::CENTER);
        tabs_box.add_theme_constant_override("separation", 10);
        col.add_child(&tabs_box);

        let mut scroll = ScrollContainer::new_alloc();
        scroll.set_custom_minimum_size(Vector2::new(740.0, 340.0));
        scroll.set_h_size_flags(SizeFlags::EXPAND_FILL);

        let mut rows_box = VBoxContainer::new_alloc();
        rows_box.set_h_size_flags(SizeFlags::EXPAND_FILL);
        rows_box.add_theme_constant_override("separation", 6);
        scroll.add_child(&rows_box);
        col.add_child(&scroll);

        let mut status_label = styled_label("", 14, TEXT_MUTED, true);
        status_label.set_visible(false);
        col.add_child(&status_label);

        let mut close = Button::new_alloc();
        close.set_text("Close [Esc / F1]");
        style_button(&mut close);
        close
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::close);
        col.add_child(&close);

        let panel = psiv_window(&col, 28.0, 20.0);
        let mut holder = Control::new_alloc();
        holder.set_anchors_preset(LayoutPreset::FULL_RECT);
        center.add_child(&panel);
        holder.add_child(&center);
        backdrop.add_child(&holder);
        self.base_mut().add_child(&backdrop);

        self.backdrop = Some(backdrop);
        self.tabs_box = Some(tabs_box);
        self.rows_box = Some(rows_box);
        self.status_label = Some(status_label);
        self.close_button = Some(close);
        self.rebuild();
    }

    fn process(&mut self, _delta: f64) {
        let Some(action) = self.pending_action.take() else {
            return;
        };
        match action {
            UiAction::SelectTab(tab) => {
                self.tab = tab;
                self.listening_action = None;
                let hint = if tab == OptionsTab::Controls {
                    let family = crate::input_remap::active_controller_glyphs(
                        self.settings.input.controller_glyphs,
                    );
                    format!("Active controller glyphs: {family:?}")
                } else {
                    String::new()
                };
                self.set_status(&hint);
                self.rebuild();
            }
            UiAction::StepRow { row, delta } => {
                if let Some(effect) = activate_row(&mut self.settings, self.tab, row, delta) {
                    self.handle_effect(effect);
                }
            }
        }
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        if !self.open {
            return;
        }
        if self.listening_action.is_some() {
            if self.finish_rebind_input(&event)
                && let Some(mut vp) = self.base().get_viewport()
            {
                vp.set_input_as_handled();
            }
            return;
        }
        if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>()
            && key_ev.is_pressed()
            && !key_ev.is_echo()
        {
            match key_ev.get_keycode() {
                Key::ESCAPE => {
                    self.close();
                    if let Some(mut vp) = self.base().get_viewport() {
                        vp.set_input_as_handled();
                    }
                }
                Key::TAB => {
                    self.tab = if key_ev.is_shift_pressed() {
                        self.tab.prev()
                    } else {
                        self.tab.next()
                    };
                    self.rebuild();
                    if let Some(mut vp) = self.base().get_viewport() {
                        vp.set_input_as_handled();
                    }
                }
                _ => {}
            }
        }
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
        if window_changed && !neutral {
            viewport::apply_window_and_vsync(&settings.graphics, window_size_changed);
        }
        self.sync_viewport();
        if let Some(pp) = self.post_process.as_mut() {
            pp.bind_mut().apply(&settings.graphics, neutral);
        }
        if let Some(audio) = self.audio.as_mut() {
            audio.apply_settings(&settings.audio);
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
        let pressed = if !listening && !self.title_mods_modal_open() {
            let down = Input::singleton().is_action_pressed("psiv_options");
            let edge = down && !self.options_key_down;
            self.options_key_down = down;
            edge
        } else {
            false
        };

        if pressed && let Some(ui) = self.options_ui.as_mut() {
            let next_open = !ui.bind().is_open();
            let snapshot = self.settings_store.settings().clone();
            ui.bind_mut().set_open(next_open, &snapshot);
        }

        let dirty = self
            .options_ui
            .as_mut()
            .and_then(|ui| ui.bind_mut().take_dirty());
        if let Some((flags, updated)) = dirty {
            *self.settings_store.settings_mut() = updated;
            if let Err(err) = self.settings_store.save() {
                godot_warn!("settings save failed: {err}");
            }
            self.apply_live_settings(flags.window, flags.window_size);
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
