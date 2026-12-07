//! Live `F1` (`psiv_options`) cobalt-blue 4-tab Options overlay and live
//! settings application bridge on `Field`.

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, SizeFlags};
use godot::classes::{
    Button, CanvasLayer, CenterContainer, ColorRect, Control, DisplayServer, HBoxContainer,
    ICanvasLayer, Input, InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey,
    Label, ScrollContainer, VBoxContainer,
};
use godot::global::{HorizontalAlignment, Key};
use godot::obj::{EngineEnum, Singleton};
use godot::prelude::*;
use psiv_data::settings::{
    BattleRngMode as DataBattleRngMode, BindingSlot, MONITOR_INDEX_RANGE, PlayerSettings,
};

use crate::Field;
use crate::input_remap::{key_to_name, sync_input_map};
use crate::options_model::{
    OptionsTab, RowControl, RowEffect, activate_row, format_binding_slot, reset_one, reset_tab,
    rows_for_tab, sections_for_tab, start_rebind,
};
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
    StartRebind { row: usize, slot: BindingSlot },
    ResetRow(usize),
    ResetTab,
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct OptionsOverlay {
    base: Base<CanvasLayer>,
    open: bool,
    tab: OptionsTab,
    settings: PlayerSettings,
    listening_rebind: Option<(String, BindingSlot)>,
    dirty: DirtyFlags,
    pending_action: Option<UiAction>,

    backdrop: Option<Gd<ColorRect>>,
    tabs_box: Option<Gd<HBoxContainer>>,
    rows_box: Option<Gd<VBoxContainer>>,
    status_label: Option<Gd<Label>>,
    close_button: Option<Gd<Button>>,
}

fn detected_monitor_count() -> u8 {
    let ds = DisplayServer::singleton();
    if ds.get_name().to_string().eq_ignore_ascii_case("headless") {
        return 1;
    }
    let max_count = i32::from(*MONITOR_INDEX_RANGE.end()) + 1;
    ds.get_screen_count().clamp(1, max_count) as u8
}

impl OptionsOverlay {
    pub(crate) fn create(settings: PlayerSettings) -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            open: false,
            tab: OptionsTab::Graphics,
            settings,
            listening_rebind: None,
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
        self.listening_rebind.is_some()
    }

    pub(crate) fn set_open(&mut self, open: bool, settings: &PlayerSettings) {
        self.open = open;
        self.listening_rebind = None;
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
        self.listening_rebind = None;
        if let Some(backdrop) = self.backdrop.as_mut() {
            backdrop.set_visible(false);
        }
        self.set_status("");
    }

    fn reset_tab_clicked(&mut self) {
        self.queue_action(UiAction::ResetTab);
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
            RowEffect::PresetApplied(preset) => {
                self.dirty.any = true;
                self.set_status(&format!("Applied {} preset.", preset.label()));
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
            RowEffect::StartRebind { action, slot } => {
                self.set_status(&format!(
                    "Press any key or controller button for `{action}` ({}) (Esc cancels)...",
                    slot.label()
                ));
                self.listening_rebind = Some((action, slot));
                return;
            }
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let owner = self.to_gd();
        let monitor_count = detected_monitor_count();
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
            let rows = rows_for_tab(&self.settings, self.tab, monitor_count);
            for section in sections_for_tab(&rows) {
                let header = styled_label(section.title, 13, TEXT_GOLD, false);
                rows_box.add_child(&header);

                for (idx, row) in rows
                    .iter()
                    .enumerate()
                    .skip(section.start_row)
                    .take(section.row_count)
                {
                    let mut hbox = HBoxContainer::new_alloc();
                    hbox.set_h_size_flags(SizeFlags::EXPAND_FILL);
                    hbox.add_theme_constant_override("separation", 8);

                    let label_text = if row.is_default {
                        row.label.clone()
                    } else {
                        format!("* {}", row.label)
                    };
                    let label_color = if row.is_default {
                        TEXT_WHITE
                    } else {
                        TEXT_GOLD
                    };
                    let mut label = styled_label_aligned(
                        &label_text,
                        15,
                        label_color,
                        false,
                        HorizontalAlignment::LEFT,
                    );
                    label.set_h_size_flags(SizeFlags::EXPAND_FILL);
                    hbox.add_child(&label);

                    if !matches!(row.control, RowControl::Binding { .. }) {
                        let value_label = styled_label_aligned(
                            &row.value,
                            15,
                            TEXT_CYAN,
                            false,
                            HorizontalAlignment::RIGHT,
                        );
                        hbox.add_child(&value_label);
                    }

                    match row.control {
                        RowControl::Slider {
                            min,
                            max,
                            step,
                            value,
                        } => {
                            let tip = format!("{min}..={max} (step {step})");
                            let mut minus = Button::new_alloc();
                            minus.set_text("<");
                            minus.set_disabled(value <= min);
                            minus.set_tooltip_text(&tip);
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
                            plus.set_disabled(value >= max);
                            plus.set_tooltip_text(&tip);
                            style_compact_button(&mut plus);
                            let mut owner_p = owner.clone();
                            plus.signals().pressed().connect(move || {
                                owner_p
                                    .bind_mut()
                                    .queue_action(UiAction::StepRow { row: idx, delta: 1 });
                            });
                            hbox.add_child(&plus);
                        }
                        RowControl::Cycle { index, count } => {
                            let tip = format!("{}/{count}", index + 1);
                            let mut minus = Button::new_alloc();
                            minus.set_text("<");
                            minus.set_disabled(count <= 1);
                            minus.set_tooltip_text(&tip);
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
                            plus.set_disabled(count <= 1);
                            plus.set_tooltip_text(&tip);
                            style_compact_button(&mut plus);
                            let mut owner_p = owner.clone();
                            plus.signals().pressed().connect(move || {
                                owner_p
                                    .bind_mut()
                                    .queue_action(UiAction::StepRow { row: idx, delta: 1 });
                            });
                            hbox.add_child(&plus);
                        }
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
                        RowControl::Toggle(enabled) => {
                            let mut toggle = Button::new_alloc();
                            toggle.set_text(if enabled { "On" } else { "Off" });
                            style_compact_button(&mut toggle);
                            let mut owner_t = owner.clone();
                            toggle.signals().pressed().connect(move || {
                                owner_t
                                    .bind_mut()
                                    .queue_action(UiAction::StepRow { row: idx, delta: 0 });
                            });
                            hbox.add_child(&toggle);
                        }
                        RowControl::Binding { action } => {
                            for slot in [BindingSlot::Primary, BindingSlot::Secondary] {
                                let label = format_binding_slot(&self.settings, action, slot);
                                let mut btn = Button::new_alloc();
                                let tag = if slot == BindingSlot::Primary {
                                    "1"
                                } else {
                                    "2"
                                };
                                btn.set_text(&format!("{tag}: {label}"));
                                style_compact_button(&mut btn);
                                let mut owner_b = owner.clone();
                                btn.signals().pressed().connect(move || {
                                    owner_b
                                        .bind_mut()
                                        .queue_action(UiAction::StartRebind { row: idx, slot });
                                });
                                hbox.add_child(&btn);
                            }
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

                    if !matches!(row.control, RowControl::ActionTrigger) {
                        let mut reset_btn = Button::new_alloc();
                        reset_btn.set_text("Reset");
                        reset_btn.set_disabled(row.is_default);
                        style_compact_button(&mut reset_btn);
                        let mut owner_r = owner.clone();
                        reset_btn.signals().pressed().connect(move || {
                            owner_r.bind_mut().queue_action(UiAction::ResetRow(idx));
                        });
                        hbox.add_child(&reset_btn);
                    }

                    let mut panel = psiv_compact_panel(&hbox, 12.0, 6.0, BORDER_STEEL);
                    panel.set_tooltip_text(row.description);
                    rows_box.add_child(&panel);
                }
            }
        }
    }

    fn finish_rebind_input(&mut self, event: &Gd<InputEvent>) -> bool {
        let Some((action, slot)) = self.listening_rebind.clone() else {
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
                self.listening_rebind = None;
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
                entry.set_key_in_slot(slot, name.clone());
                self.listening_rebind = None;
                self.set_status(&format!(
                    "Bound `{action}` {} key to `{name}`.",
                    slot.label()
                ));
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
                entry.set_joy_button_in_slot(slot, btn);
                self.listening_rebind = None;
                self.set_status(&format!(
                    "Bound `{action}` {} controller button {btn}.",
                    slot.label()
                ));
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
                entry.set_joy_axis_in_slot(slot, axis, val > 0.0);
                self.listening_rebind = None;
                self.set_status(&format!(
                    "Bound `{action}` {} controller axis {axis}.",
                    slot.label()
                ));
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

        let mut footer = HBoxContainer::new_alloc();
        footer.add_theme_constant_override("separation", 10);

        let mut reset_tab_btn = Button::new_alloc();
        reset_tab_btn.set_text("Reset Tab");
        style_button(&mut reset_tab_btn);
        reset_tab_btn
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::reset_tab_clicked);
        footer.add_child(&reset_tab_btn);

        let mut close = Button::new_alloc();
        close.set_text("Close [Esc / F1]");
        close.set_h_size_flags(SizeFlags::EXPAND_FILL);
        style_button(&mut close);
        close
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::close);
        footer.add_child(&close);
        col.add_child(&footer);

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
        let monitor_count = detected_monitor_count();
        match action {
            UiAction::SelectTab(tab) => {
                self.tab = tab;
                self.listening_rebind = None;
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
                if let Some(effect) =
                    activate_row(&mut self.settings, self.tab, row, delta, monitor_count)
                {
                    self.handle_effect(effect);
                }
            }
            UiAction::StartRebind { row, slot } => {
                if let Some(effect) = start_rebind(self.tab, row, slot) {
                    self.handle_effect(effect);
                }
            }
            UiAction::ResetRow(row) => {
                if let Some(effect) = reset_one(&mut self.settings, self.tab, row) {
                    self.set_status("Restored default for selected option.");
                    self.handle_effect(effect);
                }
            }
            UiAction::ResetTab => {
                let effect = reset_tab(&mut self.settings, self.tab);
                self.set_status(&format!("Reset {} tab to defaults.", self.tab.label()));
                self.handle_effect(effect);
            }
        }
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        if !self.open {
            return;
        }
        if self.listening_rebind.is_some() {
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
