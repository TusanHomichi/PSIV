//! Live `F1` (`psiv_options`) 4-tab Slate-Indigo Glass Options overlay and
//! live settings application bridge on `Field`.

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, SizeFlags};
use godot::classes::{
    Button, CanvasLayer, CenterContainer, Control, DisplayServer, HBoxContainer, ICanvasLayer,
    Input, InputEvent, InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, Label,
    ScrollContainer, VBoxContainer,
};
use godot::global::{HorizontalAlignment, Key};
use godot::obj::{EngineEnum, Singleton};
use godot::prelude::*;
use psiv_data::settings::{
    BattleRngMode as DataBattleRngMode, BindingSlot, MONITOR_INDEX_RANGE, PlayerSettings,
};

use crate::Field;
use crate::input_remap::{active_controller_glyphs, key_to_name, sync_input_map};
use crate::options_model::{
    OptionsTab, RowControl, RowEffect, activate_row, format_binding_slot, reset_one, reset_tab,
    rows_for_tab, sections_for_tab, start_rebind,
};
use crate::shell_ui::{
    BORDER_GLASS, BlurBackdrop, ChoicePill, DescriptionPane, LAYER_OPTIONS, OverlayBounds,
    PanelTransition, PromptAction, SliderWidget, TEXT_GOLD, TEXT_MUTED, TEXT_WHITE, ToastTone,
    TogglePill, build_prompt_footer, clear_children, compact_card, divider, glass_window,
    scaled_font, section_header, style_compact_button, style_primary_button, style_tab_button,
    styled_label, styled_label_aligned, ui_scale_factor,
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
    FocusDescription(&'static str),
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct OptionsOverlay {
    base: Base<CanvasLayer>,
    tab: OptionsTab,
    settings: PlayerSettings,
    listening_rebind: Option<(String, BindingSlot)>,
    dirty: DirtyFlags,
    pending_action: Option<UiAction>,
    pending_toast: Option<(ToastTone, String, String)>,
    transition: PanelTransition,

    blur: Option<BlurBackdrop>,
    panel_holder: Option<Gd<Control>>,
    card_col: Option<Gd<VBoxContainer>>,
    scroll: Option<Gd<ScrollContainer>>,
    tabs_box: Option<Gd<HBoxContainer>>,
    rows_box: Option<Gd<VBoxContainer>>,
    desc_pane: Option<DescriptionPane>,
    status_label: Option<LabelOrEmpty>,
    footer_prompts: Option<Gd<HBoxContainer>>,
    close_button: Option<Gd<Button>>,
}

type LabelOrEmpty = Gd<Label>;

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
            tab: OptionsTab::Graphics,
            settings,
            listening_rebind: None,
            dirty: DirtyFlags::default(),
            pending_action: None,
            pending_toast: None,
            transition: PanelTransition::new_closed(),
            blur: None,
            panel_holder: None,
            card_col: None,
            scroll: None,
            tabs_box: None,
            rows_box: None,
            desc_pane: None,
            status_label: None,
            footer_prompts: None,
            close_button: None,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.transition.is_open()
    }

    pub(crate) fn is_listening(&self) -> bool {
        self.listening_rebind.is_some()
    }

    fn viewport_size(&self) -> Vector2 {
        self.base()
            .get_viewport()
            .map_or(Vector2::new(1280.0, 800.0), |vp| vp.get_visible_rect().size)
    }

    fn ui_scale(&self) -> f32 {
        let vp = self.viewport_size();
        ui_scale_factor(vp.y, self.settings.graphics.ui_scale_pct)
    }

    pub(crate) fn set_open(&mut self, open: bool, settings: &PlayerSettings) {
        self.listening_rebind = None;
        if open {
            self.settings = settings.clone();
            self.transition
                .set_open(true, self.settings.graphics.reduce_flashes);
            self.sync_bounds();
            self.rebuild();
            self.sync_transition_visuals();
            if let Some(close) = self.close_button.as_mut() {
                close.grab_focus();
            }
        } else {
            self.transition
                .set_open(false, self.settings.graphics.reduce_flashes);
            self.sync_transition_visuals();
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

    pub(crate) fn take_pending_toast(&mut self) -> Option<(ToastTone, String, String)> {
        self.pending_toast.take()
    }

    fn queue_action(&mut self, action: UiAction) {
        self.pending_action = Some(action);
    }

    fn close(&mut self) {
        self.listening_rebind = None;
        self.transition
            .set_open(false, self.settings.graphics.reduce_flashes);
        self.sync_transition_visuals();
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

    fn sync_bounds(&mut self) {
        let vp = self.viewport_size();
        let bounds = OverlayBounds::for_viewport(vp, false);
        let scale = self.ui_scale();
        if let Some(blur) = self.blur.as_mut() {
            blur.set_region(bounds.blur_rect, vp.x, bounds.scrim_tint);
        }
        if let Some(col) = self.card_col.as_mut() {
            let w = (bounds.panel_rect.size.x - 56.0).max(560.0);
            col.set_custom_minimum_size(Vector2::new(w, 0.0));
        }
        if let Some(scroll) = self.scroll.as_mut() {
            let w = (bounds.panel_rect.size.x - 64.0).max(540.0);
            let h = (bounds.panel_rect.size.y - 250.0 * scale).max(280.0);
            scroll.set_custom_minimum_size(Vector2::new(w, h));
        }
    }

    fn sync_transition_visuals(&mut self) {
        let visible = self.transition.is_visible();
        let alpha = self.transition.eased_alpha();
        let vp = self.viewport_size();
        let bounds = OverlayBounds::for_viewport(vp, false);
        if let Some(blur) = self.blur.as_mut() {
            blur.set_active(visible);
            if visible {
                blur.set_region(bounds.blur_rect, vp.x, bounds.scrim_tint);
                blur.set_intensity(alpha, bounds.scrim_tint);
            }
        }
        if let Some(holder) = self.panel_holder.as_mut() {
            holder.set_visible(visible);
            if visible {
                holder.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, alpha));
                holder.set_position(Vector2::new(0.0, self.transition.slide_offset_px()));
            }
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
                let msg = format!("Applied {} preset.", preset.label());
                self.set_status(&msg);
                self.pending_toast = Some((
                    ToastTone::Success,
                    format!("{} Applied", preset.label()),
                    "Display, audio, and HUD defaults updated.".to_owned(),
                ));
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
        self.sync_bounds();
        self.rebuild();
    }

    fn wire_focus_desc(btn: &mut Gd<Button>, owner: &Gd<Self>, desc: &'static str) {
        let mut owner_f = owner.clone();
        btn.signals().focus_entered().connect(move || {
            owner_f
                .bind_mut()
                .queue_action(UiAction::FocusDescription(desc));
        });
        let mut owner_h = owner.clone();
        btn.signals().mouse_entered().connect(move || {
            owner_h
                .bind_mut()
                .queue_action(UiAction::FocusDescription(desc));
        });
    }

    fn rebuild(&mut self) {
        let owner = self.to_gd();
        let monitor_count = detected_monitor_count();
        let scale = self.ui_scale();
        let font_row = scaled_font(14, scale);

        if let Some(tabs) = self.tabs_box.as_mut() {
            clear_children(tabs.upcast_mut::<godot::classes::Node>());
            for &tab in OptionsTab::ALL {
                let mut btn = Button::new_alloc();
                let active = tab == self.tab;
                btn.set_text(tab.label());
                style_tab_button(&mut btn, active);
                let mut owner_clone = owner.clone();
                btn.signals().pressed().connect(move || {
                    owner_clone
                        .bind_mut()
                        .queue_action(UiAction::SelectTab(tab));
                });
                tabs.add_child(&btn);
            }
        }

        let mut first_desc: Option<&'static str> = None;
        if let Some(rows_box) = self.rows_box.as_mut() {
            clear_children(rows_box.upcast_mut::<godot::classes::Node>());
            let rows = rows_for_tab(&self.settings, self.tab, monitor_count);
            for section in sections_for_tab(&rows) {
                rows_box.add_child(&section_header(section.title, scale));

                for (idx, row) in rows
                    .iter()
                    .enumerate()
                    .skip(section.start_row)
                    .take(section.row_count)
                {
                    if first_desc.is_none() {
                        first_desc = Some(row.description);
                    }
                    let desc = row.description;
                    let mut hbox = HBoxContainer::new_alloc();
                    hbox.set_h_size_flags(SizeFlags::EXPAND_FILL);
                    hbox.add_theme_constant_override("separation", (8.0 * scale).round() as i32);

                    let label_text = if row.is_default {
                        row.label.clone()
                    } else {
                        format!("• {}", row.label)
                    };
                    let label_color = if row.is_default {
                        TEXT_WHITE
                    } else {
                        TEXT_GOLD
                    };
                    let mut label = styled_label_aligned(
                        &label_text,
                        font_row,
                        label_color,
                        false,
                        HorizontalAlignment::LEFT,
                    );
                    label.set_h_size_flags(SizeFlags::EXPAND_FILL);
                    hbox.add_child(&label);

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
                            Self::wire_focus_desc(&mut minus, &owner, desc);
                            let mut owner_m = owner.clone();
                            minus.signals().pressed().connect(move || {
                                owner_m.bind_mut().queue_action(UiAction::StepRow {
                                    row: idx,
                                    delta: -1,
                                });
                            });
                            hbox.add_child(&minus);

                            let slider = SliderWidget::create(value, min, max, &row.value, scale);
                            hbox.add_child(slider.root());

                            let mut plus = Button::new_alloc();
                            plus.set_text(">");
                            plus.set_disabled(value >= max);
                            plus.set_tooltip_text(&tip);
                            style_compact_button(&mut plus);
                            Self::wire_focus_desc(&mut plus, &owner, desc);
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
                            Self::wire_focus_desc(&mut minus, &owner, desc);
                            let mut owner_m = owner.clone();
                            minus.signals().pressed().connect(move || {
                                owner_m.bind_mut().queue_action(UiAction::StepRow {
                                    row: idx,
                                    delta: -1,
                                });
                            });
                            hbox.add_child(&minus);

                            let pill = ChoicePill::create(&row.value, scale);
                            hbox.add_child(pill.root());

                            let mut plus = Button::new_alloc();
                            plus.set_text(">");
                            plus.set_disabled(count <= 1);
                            plus.set_tooltip_text(&tip);
                            style_compact_button(&mut plus);
                            Self::wire_focus_desc(&mut plus, &owner, desc);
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
                            Self::wire_focus_desc(&mut minus, &owner, desc);
                            let mut owner_m = owner.clone();
                            minus.signals().pressed().connect(move || {
                                owner_m.bind_mut().queue_action(UiAction::StepRow {
                                    row: idx,
                                    delta: -1,
                                });
                            });
                            hbox.add_child(&minus);

                            let pill = ChoicePill::create(&row.value, scale);
                            hbox.add_child(pill.root());

                            let mut plus = Button::new_alloc();
                            plus.set_text(">");
                            style_compact_button(&mut plus);
                            Self::wire_focus_desc(&mut plus, &owner, desc);
                            let mut owner_p = owner.clone();
                            plus.signals().pressed().connect(move || {
                                owner_p
                                    .bind_mut()
                                    .queue_action(UiAction::StepRow { row: idx, delta: 1 });
                            });
                            hbox.add_child(&plus);
                        }
                        RowControl::Toggle(enabled) => {
                            let pill = TogglePill::create(enabled, scale);
                            hbox.add_child(pill.root());

                            let mut toggle = Button::new_alloc();
                            toggle.set_text(if enabled { "Disable" } else { "Enable" });
                            style_compact_button(&mut toggle);
                            Self::wire_focus_desc(&mut toggle, &owner, desc);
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
                                Self::wire_focus_desc(&mut btn, &owner, desc);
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
                            let pill = ChoicePill::create(&row.value, scale);
                            hbox.add_child(pill.root());

                            let mut pick = Button::new_alloc();
                            pick.set_text("Select");
                            style_compact_button(&mut pick);
                            Self::wire_focus_desc(&mut pick, &owner, desc);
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
                        Self::wire_focus_desc(&mut reset_btn, &owner, desc);
                        let mut owner_r = owner.clone();
                        reset_btn.signals().pressed().connect(move || {
                            owner_r.bind_mut().queue_action(UiAction::ResetRow(idx));
                        });
                        hbox.add_child(&reset_btn);
                    }

                    let mut panel = compact_card(&hbox, 12.0 * scale, 6.0 * scale, BORDER_GLASS);
                    panel.set_tooltip_text(row.description);
                    rows_box.add_child(&panel);
                }
            }
        }

        if let (Some(pane), Some(desc)) = (self.desc_pane.as_mut(), first_desc) {
            pane.set_text(desc);
        }

        if let Some(prompts_host) = self.footer_prompts.as_mut() {
            clear_children(prompts_host.upcast_mut::<godot::classes::Node>());
            let family = active_controller_glyphs(self.settings.input.controller_glyphs);
            let strip = build_prompt_footer(
                family,
                &[
                    (PromptAction::PrevNextTab, "Tab"),
                    (PromptAction::Navigate, "Move"),
                    (PromptAction::Adjust, "Adjust"),
                    (PromptAction::Reset, "Reset"),
                    (PromptAction::Cancel, "Close"),
                    (PromptAction::Options, "Toggle"),
                ],
                scale,
            );
            prompts_host.add_child(&strip);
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

#[godot_api]
impl ICanvasLayer for OptionsOverlay {
    fn ready(&mut self) {
        self.base_mut().set_layer(LAYER_OPTIONS);

        let vp = self.viewport_size();
        let bounds = OverlayBounds::for_viewport(vp, false);
        let scale = self.ui_scale();
        let mut blur = BlurBackdrop::attach_to(&mut self.base_mut(), bounds.scrim_tint);
        blur.set_region(bounds.blur_rect, vp.x, bounds.scrim_tint);

        let mut center = CenterContainer::new_alloc();
        center.set_anchors_preset(LayoutPreset::FULL_RECT);

        let mut col = VBoxContainer::new_alloc();
        col.set_custom_minimum_size(Vector2::new(760.0, 0.0));
        col.add_theme_constant_override("separation", (10.0 * scale).round() as i32);
        col.add_child(&styled_label(
            "OPTIONS",
            scaled_font(22, scale),
            TEXT_GOLD,
            false,
        ));
        col.add_child(&divider());

        let mut tabs_box = HBoxContainer::new_alloc();
        tabs_box.set_alignment(AlignmentMode::CENTER);
        tabs_box.add_theme_constant_override("separation", (8.0 * scale).round() as i32);
        col.add_child(&tabs_box);

        let mut scroll = ScrollContainer::new_alloc();
        scroll.set_custom_minimum_size(Vector2::new(740.0, 340.0));
        scroll.set_h_size_flags(SizeFlags::EXPAND_FILL);

        let mut rows_box = VBoxContainer::new_alloc();
        rows_box.set_h_size_flags(SizeFlags::EXPAND_FILL);
        rows_box.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
        scroll.add_child(&rows_box);
        col.add_child(&scroll);

        let desc_pane = DescriptionPane::create("Select a setting to customize.", scale);
        col.add_child(desc_pane.root());

        let mut status_label = styled_label("", scaled_font(13, scale), TEXT_MUTED, true);
        status_label.set_visible(false);
        col.add_child(&status_label);

        let mut footer = HBoxContainer::new_alloc();
        footer.add_theme_constant_override("separation", 10);

        let mut reset_tab_btn = Button::new_alloc();
        reset_tab_btn.set_text("Reset Tab");
        style_primary_button(&mut reset_tab_btn);
        reset_tab_btn
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::reset_tab_clicked);
        footer.add_child(&reset_tab_btn);

        let mut close = Button::new_alloc();
        close.set_text("Close [Esc / F1]");
        close.set_h_size_flags(SizeFlags::EXPAND_FILL);
        style_primary_button(&mut close);
        close
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::close);
        footer.add_child(&close);
        col.add_child(&footer);

        let footer_prompts = HBoxContainer::new_alloc();
        col.add_child(&footer_prompts);

        let panel = glass_window(&col, 24.0, 18.0);
        let mut holder = Control::new_alloc();
        holder.set_anchors_preset(LayoutPreset::FULL_RECT);
        holder.set_visible(false);
        center.add_child(&panel);
        holder.add_child(&center);
        self.base_mut().add_child(&holder);

        self.blur = Some(blur);
        self.panel_holder = Some(holder);
        self.card_col = Some(col);
        self.scroll = Some(scroll);
        self.tabs_box = Some(tabs_box);
        self.rows_box = Some(rows_box);
        self.desc_pane = Some(desc_pane);
        self.status_label = Some(status_label);
        self.footer_prompts = Some(footer_prompts);
        self.close_button = Some(close);
        self.sync_bounds();
        self.rebuild();
    }

    fn process(&mut self, delta: f64) {
        if self.transition.tick(delta as f32) {
            self.sync_transition_visuals();
        }
        let Some(action) = self.pending_action.take() else {
            return;
        };
        let monitor_count = detected_monitor_count();
        match action {
            UiAction::SelectTab(tab) => {
                self.tab = tab;
                self.listening_rebind = None;
                let hint = if tab == OptionsTab::Controls {
                    let family = active_controller_glyphs(self.settings.input.controller_glyphs);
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
                self.pending_toast = Some((
                    ToastTone::Info,
                    format!("{} Tab Reset", self.tab.label()),
                    "Settings in this category restored to defaults.".to_owned(),
                ));
                self.handle_effect(effect);
            }
            UiAction::FocusDescription(desc) => {
                if let Some(pane) = self.desc_pane.as_mut() {
                    pane.set_text(desc);
                }
            }
        }
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        if !self.is_open() {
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

        let toast_req = self
            .options_ui
            .as_mut()
            .and_then(|ui| ui.bind_mut().take_pending_toast());
        if let Some((tone, title, detail)) = toast_req {
            self.show_toast(tone, &title, &detail);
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
