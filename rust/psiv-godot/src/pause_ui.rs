//! Unified Sleek Slate-Indigo Glass Pause / System Drawer (`Esc` / `F10`)
//! supporting Resume, Options, Mods, Controls Legend, Screenshot, Return to Title
//! (when in-game), and Quit to Desktop.

#[path = "pause_ui/model.rs"]
pub(crate) mod model;

use std::collections::VecDeque;

use godot::classes::control::{FocusMode, LayoutPreset, SizeFlags};
use godot::classes::scroll_container::ScrollMode;
use godot::classes::{
    Button, CanvasLayer, Control, HBoxContainer, ICanvasLayer, Input, InputEvent,
    InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, Label, PanelContainer,
    ScrollContainer, VBoxContainer,
};
use godot::global::{HorizontalAlignment, JoyAxis, JoyButton, Key};
use godot::prelude::*;
use psiv_data::settings::PlayerSettings;
use psiv_runtime::Activity;

use crate::Field;
use crate::input_remap::active_controller_glyphs;
use crate::options_ui::StickAxisState;
use crate::shell_hud::{should_pause_for_unfocus, take_trigger_down};
use crate::shell_ui::{
    BORDER_FOCUS, BORDER_GLASS, BlurBackdrop, DescriptionPane, LAYER_PAUSE, OverlayBounds,
    PanelTransition, PromptAction, TEXT_CYAN, TEXT_ERROR, TEXT_GOLD, TEXT_WHITE, ToastTone,
    UiChime, apply_window_style, build_prompt_footer, clear_children, compact_card, divider,
    joy_button_prompt_action, scaled_font, style_compact_button, style_menu_button,
    styled_label_aligned, ui_scale_factor,
};

use model::{
    PauseItem, PauseMenuState, PauseView, any_joypad_pressed, can_escape_open_pause,
    format_controls_legend,
};

fn is_guide_button_pressed(input: &Input) -> bool {
    let pads = input.get_connected_joypads();
    any_joypad_pressed((0..pads.len()).map(|i| pads.at(i) as i32), |dev| {
        input.is_joy_button_pressed(dev, JoyButton::GUIDE)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PauseCommand {
    OpenOptions,
    OpenMods,
    TakeScreenshot,
    ReturnToTitle,
    QuitGame,
}

#[derive(Clone, Copy, Debug)]
enum DrawerAction {
    ClickMenu(usize),
    HoverMenu(usize),
    ConfirmChoice(usize),
    BackToMenu,
}

/// Computes responsive scale for the Pause drawer so 4K scales cleanly while
/// small `640x448` viewports stay compact inside the 38% drawer width.
pub(crate) fn pause_drawer_scale(viewport: Vector2, ui_scale_pct: u8) -> f32 {
    let bounds = OverlayBounds::for_viewport(viewport, true);
    let scale = ui_scale_factor(viewport.y, ui_scale_pct);
    scale.min((bounds.panel_rect.size.x / 460.0).max(0.85))
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct PauseDrawer {
    base: Base<CanvasLayer>,
    state: PauseMenuState,
    stick: StickAxisState,
    settings: PlayerSettings,
    open: bool,
    transition: PanelTransition,
    pending_actions: VecDeque<DrawerAction>,
    pending_commands: VecDeque<PauseCommand>,
    pending_chime: Option<UiChime>,
    last_viewport: Vector2,

    blur: Option<BlurBackdrop>,
    holder: Option<Gd<Control>>,
    panel: Option<Gd<PanelContainer>>,
    root_col: Option<Gd<VBoxContainer>>,
    title_label: Option<Gd<Label>>,
    subtitle_label: Option<Gd<Label>>,
    menu_box: Option<Gd<VBoxContainer>>,
    menu_buttons: Vec<Gd<Button>>,
    legend_scroll: Option<Gd<ScrollContainer>>,
    legend_rows: Option<Gd<VBoxContainer>>,
    confirm_box: Option<Gd<VBoxContainer>>,
    confirm_buttons: Vec<Gd<Button>>,
    desc_pane: Option<DescriptionPane>,
    footer_prompts: Option<Gd<HBoxContainer>>,
}

impl PauseDrawer {
    pub(crate) fn create(settings: PlayerSettings) -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            state: PauseMenuState::new(),
            stick: StickAxisState::new(),
            settings,
            open: false,
            transition: PanelTransition::new_closed(),
            pending_actions: VecDeque::new(),
            pending_commands: VecDeque::new(),
            pending_chime: None,
            last_viewport: Vector2::new(1280.0, 800.0),
            blur: None,
            holder: None,
            panel: None,
            root_col: None,
            title_label: None,
            subtitle_label: None,
            menu_box: None,
            menu_buttons: Vec::new(),
            legend_scroll: None,
            legend_rows: None,
            confirm_box: None,
            confirm_buttons: Vec::new(),
            desc_pane: None,
            footer_prompts: None,
        })
    }

    pub(crate) fn set_ui_scale_pct(&mut self, ui_scale_pct: u8) {
        if self.settings.graphics.ui_scale_pct == ui_scale_pct {
            return;
        }
        self.settings.graphics.ui_scale_pct = ui_scale_pct;
        self.apply_geometry();
        if self.open || self.transition.is_visible() {
            self.rebuild_body();
            self.sync_transition_visuals();
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn open_drawer(&mut self, on_title: bool, settings: &PlayerSettings) {
        self.settings = settings.clone();
        self.state.open(on_title);
        self.stick.clear();
        self.open = true;
        self.pending_actions.clear();
        self.transition
            .set_open(true, self.settings.graphics.reduce_flashes);
        self.apply_geometry();
        self.rebuild_body();
        self.sync_transition_visuals();
        self.pending_chime = Some(UiChime::Confirm);
    }

    pub(crate) fn close_drawer(&mut self, play_cancel: bool) {
        if !self.open {
            return;
        }
        self.open = false;
        self.stick.clear();
        self.pending_actions.clear();
        self.transition
            .set_open(false, self.settings.graphics.reduce_flashes);
        self.sync_transition_visuals();
        if play_cancel {
            self.pending_chime = Some(UiChime::Cancel);
        }
    }

    pub(crate) fn take_command(&mut self) -> Option<PauseCommand> {
        self.pending_commands.pop_front()
    }

    pub(crate) fn take_pending_chime(&mut self) -> Option<UiChime> {
        self.pending_chime.take()
    }

    fn viewport_size(&self) -> Vector2 {
        self.base()
            .get_viewport()
            .map_or(Vector2::new(1280.0, 800.0), |vp| vp.get_visible_rect().size)
    }

    fn ui_scale(&self) -> f32 {
        pause_drawer_scale(self.viewport_size(), self.settings.graphics.ui_scale_pct)
    }

    fn apply_geometry(&mut self) {
        let vp = self.viewport_size();
        self.last_viewport = vp;
        let bounds = OverlayBounds::for_viewport(vp, true);
        let scale = self.ui_scale();
        let pad_x = 18.0 * scale;
        let pad_y = 16.0 * scale;
        if let Some(panel) = self.panel.as_mut() {
            panel.set_position(bounds.panel_rect.position);
            panel.set_size(bounds.panel_rect.size);
            apply_window_style(panel, true, pad_x, pad_y, scale);
        }
        if let Some(col) = self.root_col.as_mut() {
            col.add_theme_constant_override("separation", (10.0 * scale).round() as i32);
        }
        if let Some(sub) = self.subtitle_label.as_mut() {
            sub.add_theme_font_size_override("font_size", scaled_font(11, scale));
        }
        if let Some(title) = self.title_label.as_mut() {
            title.add_theme_font_size_override("font_size", scaled_font(22, scale));
        }
        if let Some(mb) = self.menu_box.as_mut() {
            mb.add_theme_constant_override("separation", (8.0 * scale).round() as i32);
        }
        if let Some(lr) = self.legend_rows.as_mut() {
            lr.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
        }
        if let Some(cb) = self.confirm_box.as_mut() {
            cb.add_theme_constant_override("separation", (10.0 * scale).round() as i32);
        }
        if let Some(desc) = self.desc_pane.as_mut() {
            desc.apply_scale(scale);
        }
    }

    fn sync_transition_visuals(&mut self) {
        let visible = self.transition.is_visible();
        let alpha = self.transition.eased_alpha();
        let vp = self.viewport_size();
        if visible && (vp - self.last_viewport).length_squared() > 0.5 {
            self.apply_geometry();
            self.rebuild_body();
        }
        let bounds = OverlayBounds::for_viewport(vp, true);
        if let Some(blur) = self.blur.as_mut() {
            blur.set_active(visible);
            if visible {
                blur.set_region(bounds.blur_rect, vp.x, bounds.scrim_tint);
                blur.set_intensity(alpha, bounds.scrim_tint);
            }
        }
        if let Some(holder) = self.holder.as_mut() {
            holder.set_visible(visible);
            if visible {
                holder.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, alpha));
            }
        }
    }

    fn sync_focus_styles(&mut self) {
        let scale = self.ui_scale();
        for (idx, btn) in self.menu_buttons.iter_mut().enumerate() {
            style_menu_button(btn, idx == self.state.selected, scale);
        }
        for (idx, btn) in self.confirm_buttons.iter_mut().enumerate() {
            style_menu_button(btn, idx == self.state.confirm_selected, scale);
        }
        if let Some(desc) = self.desc_pane.as_mut() {
            let text = match self.state.view {
                PauseView::Menu => self.state.selected_item().description(),
                PauseView::ControlsLegend => {
                    "Active key and controller mappings (Esc / B returns)."
                }
                PauseView::ConfirmReturnToTitle => {
                    "Confirm returning to Title Screen or Cancel to keep playing."
                }
            };
            desc.set_text(text);
        }
    }

    fn rebuild_body(&mut self) {
        let scale = self.ui_scale();
        let owner = self.to_gd();
        if let Some(title) = self.title_label.as_mut() {
            let heading = match self.state.view {
                PauseView::Menu => {
                    if self.state.on_title {
                        "SYSTEM"
                    } else {
                        "PAUSED"
                    }
                }
                PauseView::ControlsLegend => "CONTROLS LEGEND",
                PauseView::ConfirmReturnToTitle => "RETURN TO TITLE",
            };
            title.set_text(heading);
        }
        if let Some(sub) = self.subtitle_label.as_mut() {
            sub.set_text(if self.state.on_title {
                "TITLE SCREEN SHELL"
            } else {
                "GAME PAUSED"
            });
        }

        let view = self.state.view;
        if let Some(mb) = self.menu_box.as_mut() {
            mb.set_visible(view == PauseView::Menu);
            if view == PauseView::Menu {
                clear_children(mb.upcast_mut::<godot::classes::Node>());
                self.menu_buttons.clear();
                for (idx, item) in self.state.items().into_iter().enumerate() {
                    let mut btn = Button::new_alloc();
                    btn.set_text(item.label());
                    btn.set_focus_mode(FocusMode::NONE);
                    let mut own_c = owner.clone();
                    btn.signals().pressed().connect(move || {
                        own_c
                            .bind_mut()
                            .pending_actions
                            .push_back(DrawerAction::ClickMenu(idx));
                    });
                    let mut own_h = owner.clone();
                    btn.signals().mouse_entered().connect(move || {
                        own_h
                            .bind_mut()
                            .pending_actions
                            .push_back(DrawerAction::HoverMenu(idx));
                    });
                    mb.add_child(&btn);
                    self.menu_buttons.push(btn);
                }
            }
        }

        if let Some(scroll) = self.legend_scroll.as_mut() {
            scroll.set_visible(view == PauseView::ControlsLegend);
            scroll.set_v_scroll(0);
        }
        if view == PauseView::ControlsLegend
            && let Some(rows_box) = self.legend_rows.as_mut()
        {
            clear_children(rows_box.upcast_mut::<godot::classes::Node>());
            let glyphs = active_controller_glyphs(self.settings.input.controller_glyphs);
            let font_sz = scaled_font(12, scale);
            for (action, binding) in format_controls_legend(&self.settings, glyphs) {
                let mut hbox = HBoxContainer::new_alloc();
                hbox.set_h_size_flags(SizeFlags::EXPAND_FILL);
                hbox.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
                let mut left = styled_label_aligned(
                    &action,
                    font_sz,
                    TEXT_WHITE,
                    false,
                    HorizontalAlignment::LEFT,
                );
                left.set_h_size_flags(SizeFlags::EXPAND_FILL);
                let right = styled_label_aligned(
                    &binding,
                    font_sz,
                    TEXT_CYAN,
                    false,
                    HorizontalAlignment::RIGHT,
                );
                hbox.add_child(&left);
                hbox.add_child(&right);
                rows_box.add_child(&compact_card(&hbox, 9.0 * scale, 5.0 * scale, BORDER_GLASS));
            }
            let mut back_btn = Button::new_alloc();
            back_btn.set_text("Back to Pause Menu");
            back_btn.set_focus_mode(FocusMode::NONE);
            style_compact_button(&mut back_btn, scale);
            back_btn.set_h_size_flags(SizeFlags::EXPAND_FILL);
            let mut own_b = owner.clone();
            back_btn.signals().pressed().connect(move || {
                own_b
                    .bind_mut()
                    .pending_actions
                    .push_back(DrawerAction::BackToMenu);
            });
            rows_box.add_child(&back_btn);
        }

        if let Some(cb) = self.confirm_box.as_mut() {
            cb.set_visible(view == PauseView::ConfirmReturnToTitle);
            if view == PauseView::ConfirmReturnToTitle {
                clear_children(cb.upcast_mut::<godot::classes::Node>());
                self.confirm_buttons.clear();
                let warn = styled_label_aligned(
                    "Return to the Title Screen?\nAny unsaved progress since your last save will be lost.",
                    scaled_font(14, scale),
                    TEXT_ERROR,
                    true,
                    HorizontalAlignment::CENTER,
                );
                let card = compact_card(&warn, 14.0 * scale, 12.0 * scale, BORDER_FOCUS);
                cb.add_child(&card);
                for (idx, text) in ["Keep Playing", "Return to Title"].into_iter().enumerate() {
                    let mut btn = Button::new_alloc();
                    btn.set_text(text);
                    btn.set_focus_mode(FocusMode::NONE);
                    let mut own_c = owner.clone();
                    btn.signals().pressed().connect(move || {
                        own_c
                            .bind_mut()
                            .pending_actions
                            .push_back(DrawerAction::ConfirmChoice(idx));
                    });
                    cb.add_child(&btn);
                    self.confirm_buttons.push(btn);
                }
            }
        }

        if let Some(prompts) = self.footer_prompts.as_mut() {
            clear_children(prompts.upcast_mut::<godot::classes::Node>());
            let family = active_controller_glyphs(self.settings.input.controller_glyphs);
            let hints = match view {
                PauseView::Menu => [
                    (PromptAction::Navigate, "Move"),
                    (PromptAction::Confirm, "Select"),
                    (PromptAction::Cancel, "Resume"),
                ],
                PauseView::ControlsLegend | PauseView::ConfirmReturnToTitle => [
                    (PromptAction::Navigate, "Move"),
                    (PromptAction::Confirm, "Confirm"),
                    (PromptAction::Cancel, "Back"),
                ],
            };
            prompts.add_child(&build_prompt_footer(family, &hints, scale * 0.92));
        }

        self.sync_focus_styles();
    }

    fn activate_menu_item(&mut self, item: PauseItem) {
        match item {
            PauseItem::Resume => self.close_drawer(true),
            PauseItem::Options => {
                self.close_drawer(false);
                self.pending_commands.push_back(PauseCommand::OpenOptions);
                self.pending_chime = Some(UiChime::Confirm);
            }
            PauseItem::Mods => {
                self.close_drawer(false);
                self.pending_commands.push_back(PauseCommand::OpenMods);
                self.pending_chime = Some(UiChime::Confirm);
            }
            PauseItem::ControlsLegend => {
                self.state.enter_legend();
                self.rebuild_body();
                self.pending_chime = Some(UiChime::Confirm);
            }
            PauseItem::Screenshot => {
                self.open = false;
                self.transition.set_open(false, true);
                self.sync_transition_visuals();
                self.pending_commands
                    .push_back(PauseCommand::TakeScreenshot);
            }
            PauseItem::ReturnToTitle => {
                self.state.enter_confirm_title();
                self.rebuild_body();
                self.pending_chime = Some(UiChime::Confirm);
            }
            PauseItem::Quit => {
                self.pending_commands.push_back(PauseCommand::QuitGame);
            }
        }
    }

    fn activate_confirm_choice(&mut self, choice: usize) {
        if choice == 0 {
            self.state.back_to_menu();
            self.rebuild_body();
            self.pending_chime = Some(UiChime::Cancel);
        } else {
            self.close_drawer(false);
            self.pending_commands.push_back(PauseCommand::ReturnToTitle);
            self.pending_chime = Some(UiChime::Confirm);
        }
    }

    fn move_or_scroll(&mut self, delta: i32) {
        if self.state.view == PauseView::ControlsLegend {
            if let Some(scroll) = self.legend_scroll.as_mut() {
                let next = (scroll.get_v_scroll() + delta * 36).max(0);
                scroll.set_v_scroll(next);
            }
            return;
        }
        if self.state.move_selection(delta) {
            self.sync_focus_styles();
            self.pending_chime = Some(UiChime::Move);
        }
    }

    fn handle_cancel(&mut self) {
        if self.state.view == PauseView::Menu {
            self.close_drawer(true);
        } else {
            self.state.back_to_menu();
            self.rebuild_body();
            self.pending_chime = Some(UiChime::Cancel);
        }
    }

    fn handle_confirm(&mut self) {
        match self.state.view {
            PauseView::Menu => self.activate_menu_item(self.state.selected_item()),
            PauseView::ControlsLegend => self.handle_cancel(),
            PauseView::ConfirmReturnToTitle => {
                self.activate_confirm_choice(self.state.confirm_selected)
            }
        }
    }
}

#[godot_api]
impl ICanvasLayer for PauseDrawer {
    fn ready(&mut self) {
        self.base_mut().set_layer(LAYER_PAUSE);
        let vp = self.viewport_size();
        self.last_viewport = vp;
        let bounds = OverlayBounds::for_viewport(vp, true);
        let scale = self.ui_scale();

        let mut blur = BlurBackdrop::attach_to(&mut self.base_mut(), bounds.scrim_tint);
        blur.set_region(bounds.blur_rect, vp.x, bounds.scrim_tint);

        let mut col = VBoxContainer::new_alloc();
        col.set_h_size_flags(SizeFlags::EXPAND_FILL);
        col.set_v_size_flags(SizeFlags::EXPAND_FILL);
        col.add_theme_constant_override("separation", (10.0 * scale).round() as i32);

        let sub = styled_label_aligned(
            "SYSTEM",
            scaled_font(11, scale),
            TEXT_CYAN,
            false,
            HorizontalAlignment::LEFT,
        );
        col.add_child(&sub);

        let title = styled_label_aligned(
            "PAUSED",
            scaled_font(22, scale),
            TEXT_GOLD,
            false,
            HorizontalAlignment::LEFT,
        );
        col.add_child(&title);
        col.add_child(&divider());

        let mut menu_box = VBoxContainer::new_alloc();
        menu_box.set_h_size_flags(SizeFlags::EXPAND_FILL);
        menu_box.set_v_size_flags(SizeFlags::EXPAND_FILL);
        menu_box.add_theme_constant_override("separation", (8.0 * scale).round() as i32);
        col.add_child(&menu_box);

        let mut legend_scroll = ScrollContainer::new_alloc();
        legend_scroll.set_h_size_flags(SizeFlags::EXPAND_FILL);
        legend_scroll.set_v_size_flags(SizeFlags::EXPAND_FILL);
        legend_scroll.set_horizontal_scroll_mode(ScrollMode::DISABLED);
        legend_scroll.set_visible(false);
        let mut legend_rows = VBoxContainer::new_alloc();
        legend_rows.set_h_size_flags(SizeFlags::EXPAND_FILL);
        legend_rows.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
        legend_scroll.add_child(&legend_rows);
        col.add_child(&legend_scroll);

        let mut confirm_box = VBoxContainer::new_alloc();
        confirm_box.set_h_size_flags(SizeFlags::EXPAND_FILL);
        confirm_box.set_v_size_flags(SizeFlags::EXPAND_FILL);
        confirm_box.add_theme_constant_override("separation", (10.0 * scale).round() as i32);
        confirm_box.set_visible(false);
        col.add_child(&confirm_box);

        let desc_pane = DescriptionPane::create("Select an option.", scale);
        col.add_child(desc_pane.root());

        let footer_prompts = HBoxContainer::new_alloc();
        col.add_child(&footer_prompts);

        let mut panel = PanelContainer::new_alloc();
        panel.add_child(&col);

        let mut holder = Control::new_alloc();
        holder.set_anchors_preset(LayoutPreset::FULL_RECT);
        holder.set_visible(false);
        holder.add_child(&panel);
        self.base_mut().add_child(&holder);

        self.blur = Some(blur);
        self.holder = Some(holder);
        self.panel = Some(panel);
        self.root_col = Some(col);
        self.title_label = Some(title);
        self.subtitle_label = Some(sub);
        self.menu_box = Some(menu_box);
        self.legend_scroll = Some(legend_scroll);
        self.legend_rows = Some(legend_rows);
        self.confirm_box = Some(confirm_box);
        self.desc_pane = Some(desc_pane);
        self.footer_prompts = Some(footer_prompts);

        self.apply_geometry();
        self.rebuild_body();
    }

    fn process(&mut self, delta: f64) {
        let vp = self.viewport_size();
        let resized = (vp - self.last_viewport).length_squared() > 0.5;
        if self.transition.is_visible() && resized {
            self.apply_geometry();
            self.rebuild_body();
            self.sync_transition_visuals();
        }
        if self.transition.tick(delta as f32) {
            self.sync_transition_visuals();
        }
        while let Some(action) = self.pending_actions.pop_front() {
            match action {
                DrawerAction::ClickMenu(idx) => {
                    self.state.set_selected(idx);
                    self.handle_confirm();
                }
                DrawerAction::HoverMenu(idx) => {
                    self.state.set_selected(idx);
                    self.sync_focus_styles();
                }
                DrawerAction::ConfirmChoice(choice) => self.activate_confirm_choice(choice),
                DrawerAction::BackToMenu => self.handle_cancel(),
            }
        }
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        if !self.open {
            return;
        }
        if event.is_action("psiv_options") {
            return;
        }
        let handled = if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            if !key_ev.is_pressed() || key_ev.is_echo() {
                false
            } else {
                match key_ev.get_keycode() {
                    Key::ESCAPE | Key::F10 | Key::PAUSE => {
                        self.handle_cancel();
                        true
                    }
                    Key::UP | Key::W => {
                        self.move_or_scroll(-1);
                        true
                    }
                    Key::DOWN | Key::S => {
                        self.move_or_scroll(1);
                        true
                    }
                    Key::LEFT | Key::A | Key::RIGHT | Key::D
                        if self.state.view == PauseView::ConfirmReturnToTitle =>
                    {
                        self.move_or_scroll(1);
                        true
                    }
                    Key::ENTER | Key::KP_ENTER | Key::SPACE => {
                        self.handle_confirm();
                        true
                    }
                    _ => false,
                }
            }
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            if !btn_ev.is_pressed() {
                false
            } else {
                let glyphs = active_controller_glyphs(self.settings.input.controller_glyphs);
                let btn = btn_ev.get_button_index();
                if let Some(action) = joy_button_prompt_action(glyphs, btn) {
                    match action {
                        PromptAction::Confirm => {
                            self.handle_confirm();
                            true
                        }
                        PromptAction::Cancel => {
                            self.handle_cancel();
                            true
                        }
                        _ => false,
                    }
                } else {
                    match btn {
                        JoyButton::GUIDE => {
                            self.handle_cancel();
                            true
                        }
                        JoyButton::DPAD_UP => {
                            self.move_or_scroll(-1);
                            true
                        }
                        JoyButton::DPAD_DOWN => {
                            self.move_or_scroll(1);
                            true
                        }
                        JoyButton::DPAD_LEFT | JoyButton::DPAD_RIGHT
                            if self.state.view == PauseView::ConfirmReturnToTitle =>
                        {
                            self.move_or_scroll(1);
                            true
                        }
                        _ => false,
                    }
                }
            }
        } else if let Ok(axis_ev) = event.clone().try_cast::<InputEventJoypadMotion>() {
            let axis = axis_ev.get_axis();
            if axis != JoyAxis::LEFT_X && axis != JoyAxis::LEFT_Y {
                false
            } else {
                let dev = axis_ev.get_device();
                let input = Input::singleton();
                let lx = input.get_joy_axis(dev, JoyAxis::LEFT_X);
                let ly = input.get_joy_axis(dev, JoyAxis::LEFT_Y);
                let (dx_opt, dy_opt) = self.stick.update(lx, ly);
                let mut axis_handled = false;
                if let Some(dy) = dy_opt {
                    if dy != 0 {
                        self.move_or_scroll(i32::from(dy));
                    }
                    axis_handled = true;
                }
                if let Some(dx) = dx_opt
                    && dx != 0
                    && self.state.view == PauseView::ConfirmReturnToTitle
                {
                    self.move_or_scroll(1);
                    axis_handled = true;
                }
                axis_handled
            }
        } else {
            false
        };
        if handled && let Some(mut vp) = self.base().get_viewport() {
            vp.set_input_as_handled();
        }
    }
}

impl Field {
    pub(crate) fn is_free_field_for_escape_pause(&self) -> bool {
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        session.activity() == Activity::Field
            && !self.battle_presentation_active()
            && !psiv_frame::camp::job_board_visible(session.job_board_view())
    }

    pub(crate) fn pause_drawer_open(&self) -> bool {
        self.pause_ui.as_ref().is_some_and(|ui| ui.bind().is_open())
    }

    /// Services screenshot hotkeys, Pause drawer triggers & commands, unfocus
    /// pause gating, and the corner HUD. Returns `true` when simulation steps
    /// should remain paused for this frame.
    pub(crate) fn poll_pause_and_shell(&mut self) -> bool {
        let neutral = self.settings_store.is_verification_neutral();
        if neutral {
            self.sync_shell_hud(true);
            return false;
        }

        let options_open = self
            .options_ui
            .as_ref()
            .is_some_and(|ui| ui.bind().is_open());
        let mods_open = self.title_mods_modal_open();
        self.drain_mod_requests();
        let pause_open = self.pause_drawer_open();
        let listening = self
            .options_ui
            .as_ref()
            .is_some_and(|ui| ui.bind().is_listening());

        let input = Input::singleton();
        let f12_down = !listening && input.is_physical_key_pressed(Key::F12);
        if take_trigger_down(f12_down, &mut self.shell_state.screenshot_key_down) {
            self.schedule_screenshot(1);
        }

        if self.shell_state.pending_screenshot_frames > 0 {
            self.shell_state.pending_screenshot_frames -= 1;
            if self.shell_state.pending_screenshot_frames == 0 {
                self.capture_screenshot_now();
            }
        }

        let on_title = self.session.as_ref().is_some_and(|s| s.title().is_some());
        let title_phase = self
            .session
            .as_ref()
            .and_then(|s| s.title().map(|t| t.phase));
        let esc_down = input.is_physical_key_pressed(Key::ESCAPE);
        let pause_trigger_down = esc_down
            || input.is_physical_key_pressed(Key::F10)
            || input.is_physical_key_pressed(Key::PAUSE)
            || is_guide_button_pressed(&input);
        let trigger_edge =
            take_trigger_down(pause_trigger_down, &mut self.shell_state.pause_key_down);

        if options_open || mods_open || pause_open {
            self.shell_state.overlay_close_grace = 2;
        } else if self.shell_state.overlay_close_grace > 0 {
            self.shell_state.overlay_close_grace -= 1;
        }

        if !options_open
            && !mods_open
            && !pause_open
            && self.shell_state.overlay_close_grace == 0
            && trigger_edge
        {
            let allow = !esc_down
                || can_escape_open_pause(
                    on_title,
                    title_phase,
                    self.is_free_field_for_escape_pause(),
                );
            if allow && let Some(ui) = self.pause_ui.as_mut() {
                let settings = self.settings_store.settings().clone();
                ui.bind_mut().open_drawer(on_title, &settings);
            }
        }

        while let Some(cmd) = self
            .pause_ui
            .as_mut()
            .and_then(|ui| ui.bind_mut().take_command())
        {
            match cmd {
                PauseCommand::OpenOptions => {
                    let snapshot = self.settings_store.settings().clone();
                    if let Some(opts) = self.options_ui.as_mut() {
                        opts.bind_mut().set_open(true, &snapshot);
                    }
                }
                PauseCommand::OpenMods => self.open_mods_manager(),
                PauseCommand::TakeScreenshot => self.schedule_screenshot(2),
                PauseCommand::ReturnToTitle => {
                    let effects = if let Some(session) = self.session.as_mut() {
                        session.start_title();
                        self.presenter
                            .borrow_mut()
                            .take_down_for_title_for_session(session)
                    } else {
                        self.presenter.borrow_mut().take_down_for_title()
                    };
                    let restored = effects.title_restored;
                    self.apply_host_effects(effects);
                    if restored {
                        self.play_sound(0xFB);
                        self.show_toast(
                            ToastTone::Info,
                            "Returned to Title",
                            "Title screen restored.",
                        );
                    }
                }
                PauseCommand::QuitGame => {
                    if let Some(audio) = self.audio.as_mut() {
                        audio.shutdown();
                    }
                    if let Some(pp) = self.post_process.as_mut() {
                        pp.bind_mut().shutdown();
                    }
                    if let Some(pb) = self.pillarbox.as_mut() {
                        pb.bind_mut().shutdown();
                    }
                    if self.base().is_inside_tree() {
                        self.base().get_tree().quit();
                    }
                    return true;
                }
            }
        }

        if let Some(chime) = self
            .pause_ui
            .as_mut()
            .and_then(|ui| ui.bind_mut().take_pending_chime())
            && let Some(audio) = self.audio.as_mut()
        {
            audio.play_ui_chime(chime);
        }

        let overlay_blocking = self.pause_drawer_open()
            || self.title_mods_modal_open()
            || self
                .options_ui
                .as_ref()
                .is_some_and(|ui| ui.bind().is_open());
        self.sync_shell_hud(overlay_blocking);

        let unfocused_paused = should_pause_for_unfocus(
            self.shell_state.window_unfocused,
            self.settings_store.settings().gameplay.pause_on_unfocus,
            false,
        );
        overlay_blocking || unfocused_paused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_drawer_scale_and_drawer_blur_bounds_scale_from_640x448_to_4k() {
        let small = Vector2::new(640.0, 448.0);
        let deck = Vector2::new(1280.0, 800.0);
        let fhd = Vector2::new(1920.0, 1080.0);
        let uhd = Vector2::new(3840.0, 2160.0);

        for vp in [small, deck, fhd, uhd] {
            let bounds = OverlayBounds::for_viewport(vp, true);
            assert_eq!(bounds.blur_rect, bounds.panel_rect);
            assert!(
                vp.x - bounds.blur_rect.size.x >= 160.0,
                "unblurred playfield width < 160 px on {}x{}",
                vp.x,
                vp.y
            );
        }

        let s_small = pause_drawer_scale(small, 100);
        let s_deck = pause_drawer_scale(deck, 100);
        let s_fhd = pause_drawer_scale(fhd, 100);
        let s_uhd_100 = pause_drawer_scale(uhd, 100);
        let s_uhd_150 = pause_drawer_scale(uhd, 150);
        assert!(s_small < s_deck && s_deck < s_fhd && s_fhd < s_uhd_100);
        assert!(s_uhd_150 > s_uhd_100);
        assert!((s_uhd_100 - 2.0).abs() < 1e-4);
    }
}
