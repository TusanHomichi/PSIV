//! On-screen PSIV-styled error panel shown when a mod fails to load (#785).
//!
//! Replaces the silent early return in `Field::ready()` so a broken mod names
//! the offending mod, file, and error detail on screen with direct recovery
//! actions (Disable & Retry, Retry, or Launch Unmodified for this session).

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, SizeFlags};
use godot::classes::scroll_container::ScrollMode;
use godot::classes::{
    Button, CanvasLayer, CenterContainer, HBoxContainer, ICanvasLayer, InputEvent,
    InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, Label, MarginContainer,
    PanelContainer, ScrollContainer, VBoxContainer,
};
use godot::global::HorizontalAlignment;
use godot::prelude::*;
use kit_pack::{ModError, set_mod_enabled};
use psiv_data::ModUserSettings;
use psiv_data::settings::ControllerGlyphs;

use crate::input_remap::{active_controller_glyphs, record_joypad_input, record_keyboard_input};
use crate::install::{Install, ModSourceMode, set_session_ignore_mods};
use crate::mod_ui::{ModErrorView, apply_mod_toggle_to_user_settings};
use crate::settings_store::SettingsStore;
use crate::shell_ui::{
    BORDER_GLASS, GLASS_SURFACE, PromptAction, SetupBackdrop, TEXT_BODY, TEXT_CYAN, TEXT_ERROR,
    TEXT_GOLD, TEXT_MUTED, TEXT_WHITE, apply_window_style, build_prompt_footer, clear_children,
    compact_card, divider, glass_box, scaled_border_width, scaled_font, scaled_radius,
    style_primary_button_scaled, styled_label, styled_label_aligned, ui_scale_factor,
};

/// Resolved responsive geometry for `ModErrorScreen` fitting `640x448`..=`3840x2160`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ErrorScreenLayout {
    pub(crate) scale: f32,
    pub(crate) outer_margin: i32,
    pub(crate) header_pad_x: f32,
    pub(crate) header_pad_y: f32,
    pub(crate) card_pad_x: f32,
    pub(crate) card_pad_y: f32,
    pub(crate) column_width: f32,
}

impl ErrorScreenLayout {
    pub(crate) fn for_viewport(viewport: Vector2, ui_scale_pct: u8) -> Self {
        let vw = viewport.x.max(320.0);
        let vh = viewport.y.max(240.0);
        let raw_scale = ui_scale_factor(vh, ui_scale_pct);
        let scale = raw_scale.min((vw / 640.0).max(0.80));
        let outer_margin = (20.0 * scale).round().clamp(10.0, 48.0) as i32;
        let header_pad_x = (32.0 * scale).round().clamp(14.0, 64.0);
        let header_pad_y = (10.0 * scale).round().clamp(6.0, 26.0);
        let card_pad_x = (32.0 * scale).round().clamp(14.0, 64.0);
        let card_pad_y = (20.0 * scale).round().clamp(10.0, 44.0);
        let max_col_w = (vw - (outer_margin as f32) * 2.0 - card_pad_x * 2.0 - 8.0).max(240.0);
        let column_width = (760.0 * scale).round().clamp(240.0, 1600.0).min(max_col_w);
        Self {
            scale,
            outer_margin,
            header_pad_x,
            header_pad_y,
            card_pad_x,
            card_pad_y,
            column_width,
        }
    }
}

#[derive(Default)]
struct ErrorScreenNodes {
    margin: Option<Gd<MarginContainer>>,
    stack: Option<Gd<VBoxContainer>>,
    header_panel: Option<Gd<PanelContainer>>,
    header_box: Option<Gd<VBoxContainer>>,
    header_title: Option<Gd<Label>>,
    header_subtitle: Option<Gd<Label>>,
    main_panel: Option<Gd<PanelContainer>>,
    column: Option<Gd<VBoxContainer>>,
    headline: Option<Gd<Label>>,
    detail_panel: Option<Gd<PanelContainer>>,
    details_box: Option<Gd<VBoxContainer>>,
    mod_label: Option<Gd<Label>>,
    file_label: Option<Gd<Label>>,
    detail_label: Option<Gd<Label>>,
    recovery_label: Option<Gd<Label>>,
    buttons_box: Option<Gd<HBoxContainer>>,
    action_buttons: Vec<Gd<Button>>,
    status: Option<Gd<Label>>,
    footer_prompts: Option<Gd<HBoxContainer>>,
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct ModErrorScreen {
    base: Base<CanvasLayer>,
    view: ModErrorView,
    ui_scale_pct: u8,
    last_viewport: Vector2,
    nodes: ErrorScreenNodes,
    primary_button: Option<Gd<Button>>,
    last_glyphs: ControllerGlyphs,
    frames: u32,
    shot_taken: bool,
}

impl ModErrorScreen {
    pub(crate) fn create(
        source: ModSourceMode,
        error: ModError,
        user_mods: &ModUserSettings,
        ui_scale_pct: u8,
    ) -> Gd<Self> {
        let view = ModErrorView::from_error_with_settings(&source, &error, user_mods);
        Gd::from_init_fn(|base| Self {
            base,
            view,
            ui_scale_pct,
            last_viewport: Vector2::new(1280.0, 800.0),
            nodes: ErrorScreenNodes::default(),
            primary_button: None,
            last_glyphs: ControllerGlyphs::Keyboard,
            frames: 0,
            shot_taken: false,
        })
    }

    fn viewport_size(&self) -> Vector2 {
        self.base()
            .get_viewport()
            .map_or(Vector2::new(1280.0, 800.0), |vp| vp.get_visible_rect().size)
    }

    fn current_layout(&self) -> ErrorScreenLayout {
        ErrorScreenLayout::for_viewport(self.viewport_size(), self.ui_scale_pct)
    }

    fn apply_layout(&mut self, layout: ErrorScreenLayout) {
        let s = layout.scale;
        if let Some(margin) = self.nodes.margin.as_mut() {
            for side in ["margin_left", "margin_right", "margin_top", "margin_bottom"] {
                margin.add_theme_constant_override(side, layout.outer_margin);
            }
        }
        if let Some(stack) = self.nodes.stack.as_mut() {
            stack.add_theme_constant_override("separation", (16.0 * s).round() as i32);
        }
        if let Some(panel) = self.nodes.header_panel.as_mut() {
            apply_window_style(panel, false, layout.header_pad_x, layout.header_pad_y, s);
        }
        if let Some(hbox) = self.nodes.header_box.as_mut() {
            hbox.add_theme_constant_override("separation", (4.0 * s).round().max(2.0) as i32);
        }
        if let Some(lbl) = self.nodes.header_title.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(26, s));
        }
        if let Some(lbl) = self.nodes.header_subtitle.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(13, s));
        }
        if let Some(panel) = self.nodes.main_panel.as_mut() {
            apply_window_style(panel, false, layout.card_pad_x, layout.card_pad_y, s);
        }
        if let Some(col) = self.nodes.column.as_mut() {
            col.set_custom_minimum_size(Vector2::new(layout.column_width, 0.0));
            col.add_theme_constant_override("separation", (12.0 * s).round() as i32);
        }
        if let Some(lbl) = self.nodes.headline.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(22, s));
        }
        if let Some(panel) = self.nodes.detail_panel.as_mut() {
            panel.add_theme_stylebox_override(
                "panel",
                &glass_box(
                    GLASS_SURFACE,
                    BORDER_GLASS,
                    scaled_border_width(1, s),
                    scaled_radius(6.0, s),
                    16.0 * s,
                    12.0 * s,
                ),
            );
        }
        if let Some(det) = self.nodes.details_box.as_mut() {
            det.add_theme_constant_override("separation", (7.0 * s).round() as i32);
        }
        if let Some(lbl) = self.nodes.mod_label.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(15, s));
        }
        if let Some(lbl) = self.nodes.file_label.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(15, s));
        }
        if let Some(lbl) = self.nodes.detail_label.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(14, s));
        }
        if let Some(lbl) = self.nodes.recovery_label.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(14, s));
        }
        if let Some(btns) = self.nodes.buttons_box.as_mut() {
            btns.add_theme_constant_override("separation", (12.0 * s).round() as i32);
        }
        for btn in &mut self.nodes.action_buttons {
            style_primary_button_scaled(btn, s);
        }
        if let Some(lbl) = self.nodes.status.as_mut() {
            lbl.add_theme_font_size_override("font_size", scaled_font(14, s));
        }
    }

    fn rebuild_prompt_footer(&mut self, family: ControllerGlyphs) {
        self.last_glyphs = family;
        let scale = self.current_layout().scale;
        if let Some(host) = self.nodes.footer_prompts.as_mut() {
            clear_children(host.upcast_mut::<godot::classes::Node>());
            host.add_child(&build_prompt_footer(
                family,
                &[
                    (PromptAction::Navigate, "Move"),
                    (PromptAction::Confirm, "Select Action"),
                ],
                scale,
            ));
        }
    }

    fn sync_prompt_footer(&mut self) {
        let family = active_controller_glyphs(ControllerGlyphs::Auto);
        if family != self.last_glyphs {
            self.rebuild_prompt_footer(family);
        }
    }

    fn on_disable_and_retry(&mut self) {
        let Some(target) = self.view.disable_target.clone() else {
            return;
        };
        let saved_in_settings = match SettingsStore::update_mods(&Install::current(), |mods| {
            apply_mod_toggle_to_user_settings(mods, &target.mod_id, false);
        }) {
            Ok(saved) => saved,
            Err(error) => {
                self.show_status(&format!("Could not update settings.json: {error}"));
                return;
            }
        };
        if saved_in_settings {
            godot_print!(
                "mod error screen: disabled `{}` in settings.json; reloading",
                target.mod_id
            );
            set_session_ignore_mods(false);
            self.reload_scene();
            return;
        }
        match set_mod_enabled::<psiv_data::mods::ModManifest>(&target.mod_dir, false) {
            Ok(_) => {
                godot_print!(
                    "mod error screen: disabled `{}` at {}; reloading",
                    target.mod_id,
                    target.mod_dir.display()
                );
                set_session_ignore_mods(false);
                self.reload_scene();
            }
            Err(error) => {
                self.show_status(&format!("Could not disable mod: {error}"));
            }
        }
    }

    fn on_retry(&mut self) {
        godot_print!("mod error screen: retrying mod load");
        set_session_ignore_mods(false);
        self.reload_scene();
    }

    fn on_launch_unmodified(&mut self) {
        godot_print!("mod error screen: launching unmodified for this session");
        set_session_ignore_mods(true);
        self.reload_scene();
    }

    fn reload_scene(&mut self) {
        let base = self.base_mut();
        base.get_tree().reload_current_scene();
    }

    fn show_status(&mut self, text: &str) {
        if let Some(status) = self.nodes.status.as_mut() {
            status.set_text(text);
            status.set_visible(!text.is_empty());
        }
    }

    fn maybe_capture_debug_shot(&mut self) {
        if self.shot_taken || self.frames < 2 {
            return;
        }
        let Some(path) = crate::debug_config::value(crate::debug_config::DebugVar::Shot) else {
            self.shot_taken = true;
            return;
        };
        self.shot_taken = true;
        let Some(error) = crate::debug::save_viewport_png(&self.to_gd(), path) else {
            return;
        };
        godot_print!("debug: mod error screenshot -> {path} ({error:?})");
    }
}

#[godot_api]
impl ICanvasLayer for ModErrorScreen {
    fn ready(&mut self) {
        let vp = self.viewport_size();
        self.last_viewport = vp;
        let layout = ErrorScreenLayout::for_viewport(vp, self.ui_scale_pct);
        let s = layout.scale;

        let mut backdrop = SetupBackdrop::new_alloc();
        backdrop.set_anchors_preset(LayoutPreset::FULL_RECT);
        self.base_mut().add_child(&backdrop);

        let mut scroll = ScrollContainer::new_alloc();
        scroll.set_anchors_preset(LayoutPreset::FULL_RECT);
        scroll.set_horizontal_scroll_mode(ScrollMode::DISABLED);

        let mut margin = MarginContainer::new_alloc();
        margin.set_h_size_flags(SizeFlags::EXPAND_FILL);
        margin.set_v_size_flags(SizeFlags::EXPAND_FILL);
        for side in ["margin_left", "margin_right", "margin_top", "margin_bottom"] {
            margin.add_theme_constant_override(side, layout.outer_margin);
        }

        let mut center = CenterContainer::new_alloc();
        center.set_h_size_flags(SizeFlags::EXPAND_FILL);
        center.set_v_size_flags(SizeFlags::EXPAND_FILL);

        let mut stack = VBoxContainer::new_alloc();
        stack.set_alignment(AlignmentMode::CENTER);
        stack.add_theme_constant_override("separation", (16.0 * s).round() as i32);

        let mut header_box = VBoxContainer::new_alloc();
        header_box.set_alignment(AlignmentMode::CENTER);
        header_box.add_theme_constant_override("separation", (4.0 * s).round().max(2.0) as i32);
        let header_title = styled_label("PHANTASY STAR IV", scaled_font(26, s), TEXT_GOLD, false);
        let header_subtitle =
            styled_label(&self.view.subtitle, scaled_font(13, s), TEXT_ERROR, false);
        header_box.add_child(&header_title);
        header_box.add_child(&header_subtitle);
        let mut header_panel = PanelContainer::new_alloc();
        header_panel.add_child(&header_box);
        header_panel.set_h_size_flags(SizeFlags::SHRINK_CENTER);
        apply_window_style(
            &mut header_panel,
            false,
            layout.header_pad_x,
            layout.header_pad_y,
            s,
        );
        stack.add_child(&header_panel);

        let mut column = VBoxContainer::new_alloc();
        column.set_alignment(AlignmentMode::CENTER);
        column.set_custom_minimum_size(Vector2::new(layout.column_width, 0.0));
        column.add_theme_constant_override("separation", (12.0 * s).round() as i32);
        let headline = styled_label(&self.view.headline, scaled_font(22, s), TEXT_WHITE, true);
        column.add_child(&headline);
        column.add_child(&divider());

        let mut details = VBoxContainer::new_alloc();
        details.add_theme_constant_override("separation", (7.0 * s).round() as i32);
        let mod_label = styled_label_aligned(
            &format!("Mod:   {}", self.view.mod_label),
            scaled_font(15, s),
            TEXT_GOLD,
            true,
            HorizontalAlignment::LEFT,
        );
        let file_label = styled_label_aligned(
            &format!("File:  {}", self.view.file_label),
            scaled_font(15, s),
            TEXT_CYAN,
            true,
            HorizontalAlignment::LEFT,
        );
        let detail_label = styled_label_aligned(
            &self.view.detail,
            scaled_font(14, s),
            TEXT_ERROR,
            true,
            HorizontalAlignment::LEFT,
        );
        details.add_child(&mod_label);
        details.add_child(&file_label);
        details.add_child(&detail_label);
        let detail_panel = compact_card(&details, 16.0 * s, 12.0 * s, BORDER_GLASS);
        column.add_child(&detail_panel);

        let recovery_label = styled_label(
            &self.view.recovery_hint,
            scaled_font(14, s),
            TEXT_BODY,
            true,
        );
        column.add_child(&recovery_label);

        let mut buttons = HBoxContainer::new_alloc();
        buttons.set_alignment(AlignmentMode::CENTER);
        buttons.add_theme_constant_override("separation", (12.0 * s).round() as i32);

        let mut action_buttons = Vec::new();
        let mut first_button: Option<Gd<Button>> = None;
        if let Some(label) = &self.view.disable_button_label {
            let mut disable = Button::new_alloc();
            disable.set_text(label);
            style_primary_button_scaled(&mut disable, s);
            disable
                .signals()
                .pressed()
                .connect_other(&self.to_gd(), Self::on_disable_and_retry);
            buttons.add_child(&disable);
            first_button = Some(disable.clone());
            action_buttons.push(disable);
        }

        let mut retry = Button::new_alloc();
        retry.set_text("Retry");
        style_primary_button_scaled(&mut retry, s);
        retry
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::on_retry);
        buttons.add_child(&retry);
        if first_button.is_none() {
            first_button = Some(retry.clone());
        }
        action_buttons.push(retry);

        let mut unmodified = Button::new_alloc();
        unmodified.set_text("Launch Unmodified");
        style_primary_button_scaled(&mut unmodified, s);
        unmodified
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::on_launch_unmodified);
        buttons.add_child(&unmodified);
        action_buttons.push(unmodified);

        column.add_child(&buttons);

        let mut status = styled_label("", scaled_font(14, s), TEXT_MUTED, true);
        status.set_visible(false);
        column.add_child(&status);

        let footer_prompts = HBoxContainer::new_alloc();
        column.add_child(&footer_prompts);

        let mut main_panel = PanelContainer::new_alloc();
        main_panel.add_child(&column);
        apply_window_style(
            &mut main_panel,
            false,
            layout.card_pad_x,
            layout.card_pad_y,
            s,
        );
        stack.add_child(&main_panel);

        center.add_child(&stack);
        margin.add_child(&center);
        scroll.add_child(&margin);
        self.base_mut().add_child(&scroll);

        if let Some(mut button) = first_button {
            button.grab_focus();
            self.primary_button = Some(button);
        }
        self.nodes = ErrorScreenNodes {
            margin: Some(margin),
            stack: Some(stack),
            header_panel: Some(header_panel),
            header_box: Some(header_box),
            header_title: Some(header_title),
            header_subtitle: Some(header_subtitle),
            main_panel: Some(main_panel),
            column: Some(column),
            headline: Some(headline),
            detail_panel: Some(detail_panel),
            details_box: Some(details),
            mod_label: Some(mod_label),
            file_label: Some(file_label),
            detail_label: Some(detail_label),
            recovery_label: Some(recovery_label),
            buttons_box: Some(buttons),
            action_buttons,
            status: Some(status),
            footer_prompts: Some(footer_prompts),
        };
        self.rebuild_prompt_footer(active_controller_glyphs(ControllerGlyphs::Auto));

        godot_print!(
            "mod error screen: mod=`{}` file=`{}` detail={}",
            self.view.mod_label,
            self.view.file_label,
            self.view.detail
        );
    }

    fn process(&mut self, _delta: f64) {
        let vp = self.viewport_size();
        if (vp - self.last_viewport).length_squared() > 0.5 {
            self.last_viewport = vp;
            let layout = ErrorScreenLayout::for_viewport(vp, self.ui_scale_pct);
            self.apply_layout(layout);
            self.rebuild_prompt_footer(self.last_glyphs);
        }
        self.frames = self.frames.saturating_add(1);
        self.maybe_capture_debug_shot();
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            if key_ev.is_pressed() && !key_ev.is_echo() {
                record_keyboard_input();
                self.sync_prompt_footer();
            }
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            if btn_ev.is_pressed() {
                record_joypad_input();
                self.sync_prompt_footer();
            }
        } else if let Ok(axis_ev) = event.try_cast::<InputEventJoypadMotion>()
            && axis_ev.get_axis_value().abs() >= 0.55
        {
            record_joypad_input();
            self.sync_prompt_footer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_screen_layout_fits_640x448_without_overflow_and_scales_for_4k() {
        for (vw, vh) in [
            (640.0, 448.0),
            (1280.0, 800.0),
            (1920.0, 1080.0),
            (3840.0, 2160.0),
        ] {
            for pct in [100u8, 125, 150] {
                let layout = ErrorScreenLayout::for_viewport(Vector2::new(vw, vh), pct);
                let total_w = layout.column_width
                    + layout.card_pad_x * 2.0
                    + (layout.outer_margin as f32) * 2.0;
                assert!(
                    total_w <= vw,
                    "error card width {total_w} overflows {vw}x{vh} at {pct}%"
                );
            }
        }

        let small = ErrorScreenLayout::for_viewport(Vector2::new(640.0, 448.0), 100);
        let uhd = ErrorScreenLayout::for_viewport(Vector2::new(3840.0, 2160.0), 100);
        assert!(uhd.scale > small.scale * 2.0);
        assert!(uhd.column_width > small.column_width * 2.0);
    }
}
