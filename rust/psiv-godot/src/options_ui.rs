//! Live `F1` (`psiv_options`) controller-first Slate-Indigo Glass Options
//! overlay with a 38% live-preview Graphics drawer, smart conflict-swapping
//! input rebinding, and live Settings application on `Field`.

#[path = "options_ui/input_bridge.rs"]
mod input_bridge;
#[path = "options_ui/nav.rs"]
mod nav;
#[path = "options_ui/rebind.rs"]
mod rebind;
#[path = "options_ui/rows.rs"]
mod rows;
#[path = "options_ui/style_cache.rs"]
mod style_cache;
#[cfg(test)]
#[path = "options_ui/tests.rs"]
mod tests;

use std::collections::VecDeque;

use godot::classes::control::{FocusMode, LayoutPreset, SizeFlags};
use godot::classes::scroll_container::ScrollMode;
use godot::classes::{
    Button, CanvasLayer, Control, DisplayServer, HBoxContainer, ICanvasLayer, InputEvent, Label,
    PanelContainer, ScrollContainer, VBoxContainer,
};
use godot::global::HorizontalAlignment;
use godot::prelude::*;
use psiv_data::settings::{ControllerGlyphs, MONITOR_INDEX_RANGE, PlayerSettings};

use crate::input_remap::active_controller_glyphs;
use crate::shell_ui::{
    BlurBackdrop, DescriptionPane, LAYER_OPTIONS, OverlayBounds, PanelTransition, PromptAction,
    TEXT_CYAN, TEXT_GOLD, TEXT_MUTED, ToastTone, UiChime, apply_window_style, build_prompt_footer,
    clear_children, divider, scaled_font, style_primary_button_scaled, styled_label,
    styled_label_aligned, ui_scale_factor,
};
use psiv_shell::options_model::{
    AudioPreviewKind, OptionRow, OptionsTab, RowControl, RowEffect, activate_row,
    audio_preview_for_row, reset_one, reset_tab, rows_for_tab, start_rebind,
};

pub(crate) use nav::StickAxisState;
use nav::{HoldRepeater, OptionsNavState, RectLerp};
use rebind::RebindListenState;
use rows::{
    ActionSink, DeadzoneMeter, OptionsChrome, OptionsStyleCache, RowBuildLayout, RowSyncCtx,
    RowUiAction, RowVisual, StyleCacheKey, build_tab_rows, effective_row_scale, sync_rows_in_place,
};

/// Returns the device-aware Close button label for the active glyph family.
pub(crate) const fn close_button_label(glyphs: ControllerGlyphs) -> &'static str {
    match glyphs {
        ControllerGlyphs::Xbox => "Close [B / Start]",
        ControllerGlyphs::PlayStation => "Close [Circle]",
        ControllerGlyphs::Nintendo => "Close [B / +]",
        ControllerGlyphs::Auto | ControllerGlyphs::Keyboard => "Close [Esc / F1]",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DirtyFlags {
    pub(crate) window: bool,
    pub(crate) window_size: bool,
    pub(crate) any: bool,
}

#[derive(Clone, Copy, Debug)]
enum UiAction {
    SelectTab(OptionsTab),
    Row(RowUiAction),
    ResetTab,
    Close,
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct OptionsOverlay {
    base: Base<CanvasLayer>,
    nav: OptionsNavState,
    repeater: HoldRepeater,
    stick: StickAxisState,
    rect_lerp: RectLerp,
    settings: PlayerSettings,
    current_rows: Vec<OptionRow>,
    row_visuals: Vec<RowVisual>,
    deadzone_meter: Option<DeadzoneMeter>,
    listening_rebind: Option<RebindListenState>,
    rebind_cooldown_s: f32,
    chime_cooldown_s: f32,
    dirty: DirtyFlags,
    pending_actions: VecDeque<UiAction>,
    pending_toast: Option<(ToastTone, String, String)>,
    pending_chime: Option<UiChime>,
    transition: PanelTransition,
    last_viewport: Vector2,
    last_ui_scale_pct: u8,
    last_resolved_glyphs: ControllerGlyphs,
    style_cache: OptionsStyleCache,
    last_styled_tab: Option<OptionsTab>,
    tab_style_gen: u64,
    last_window_style: Option<StyleCacheKey>,

    blur: Option<BlurBackdrop>,
    panel_holder: Option<Gd<Control>>,
    panel: Option<Gd<PanelContainer>>,
    chrome: OptionsChrome,
    tabs_box: Option<Gd<HBoxContainer>>,
    tab_buttons: Vec<Gd<Button>>,
    scroll: Option<Gd<ScrollContainer>>,
    rows_box: Option<Gd<VBoxContainer>>,
    desc_pane: Option<DescriptionPane>,
    status_label: Option<Gd<Label>>,
    close_button: Option<Gd<Button>>,
    footer_prompts: Option<Gd<HBoxContainer>>,
}

impl ActionSink for OptionsOverlay {
    fn dispatch_row_action(owner: &mut Gd<Self>, action: RowUiAction) {
        owner.bind_mut().queue_action(UiAction::Row(action));
    }
}

fn detected_monitor_count() -> u8 {
    let ds = DisplayServer::singleton();
    if ds.get_name().to_string().eq_ignore_ascii_case("headless") {
        return 1;
    }
    let max_count = i32::from(*MONITOR_INDEX_RANGE.end()) + 1;
    ds.get_screen_count().clamp(1, max_count) as u8
}

fn tab_hint_text(tab: OptionsTab, settings: &PlayerSettings) -> String {
    if tab == OptionsTab::Controls {
        let family = active_controller_glyphs(settings.input.controller_glyphs);
        format!("Controller prompts: {family:?} (Arrows/D-Pad select Primary or Secondary slot)")
    } else {
        String::new()
    }
}

impl OptionsOverlay {
    pub(crate) fn create(settings: PlayerSettings) -> Gd<Self> {
        let initial_bounds = OverlayBounds::for_viewport(Vector2::new(1280.0, 800.0), true);
        let initial_scale = settings.graphics.ui_scale_pct;
        Gd::from_init_fn(|base| Self {
            base,
            nav: OptionsNavState::new(),
            repeater: HoldRepeater::new(),
            stick: StickAxisState::new(),
            rect_lerp: RectLerp::new(initial_bounds.panel_rect),
            settings,
            current_rows: Vec::new(),
            row_visuals: Vec::new(),
            deadzone_meter: None,
            listening_rebind: None,
            rebind_cooldown_s: 0.0,
            chime_cooldown_s: 0.0,
            dirty: DirtyFlags::default(),
            pending_actions: VecDeque::new(),
            pending_toast: None,
            pending_chime: None,
            transition: PanelTransition::new_closed(),
            last_viewport: Vector2::new(1280.0, 800.0),
            last_ui_scale_pct: initial_scale,
            last_resolved_glyphs: ControllerGlyphs::Keyboard,
            style_cache: OptionsStyleCache::new(),
            last_styled_tab: None,
            tab_style_gen: 0,
            last_window_style: None,
            blur: None,
            panel_holder: None,
            panel: None,
            chrome: OptionsChrome::default(),
            tabs_box: None,
            tab_buttons: Vec::new(),
            scroll: None,
            rows_box: None,
            desc_pane: None,
            status_label: None,
            close_button: None,
            footer_prompts: None,
        })
    }

    pub(crate) fn shutdown(&mut self) {
        self.style_cache.clear();
        self.last_styled_tab = None;
        self.last_window_style = None;
        self.row_visuals.clear();
        self.deadzone_meter = None;
        self.tab_buttons.clear();
    }

    pub(crate) fn is_open(&self) -> bool {
        self.transition.is_open()
    }

    pub(crate) fn is_listening(&self) -> bool {
        self.listening_rebind.is_some()
    }

    fn is_drawer(&self) -> bool {
        self.nav.tab() == OptionsTab::Graphics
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

    fn effective_row_scale(&self, panel_w: f32) -> f32 {
        effective_row_scale(self.ui_scale(), self.is_drawer(), panel_w)
    }

    pub(crate) fn sync_ui_scale(&mut self, ui_scale_pct: u8) {
        self.settings.graphics.ui_scale_pct = ui_scale_pct;
        if self.last_ui_scale_pct != ui_scale_pct {
            self.last_ui_scale_pct = ui_scale_pct;
            if self.is_open() {
                self.rebuild_tab();
            }
            self.apply_panel_geometry();
            if self.is_open() {
                self.sync_transition_visuals();
            }
        }
    }

    pub(super) fn cancel_rebind(&mut self, reason: &str) {
        self.listening_rebind = None;
        self.rebind_cooldown_s = 0.15;
        self.set_status(reason);
        self.queue_chime(UiChime::Cancel, false);
        self.sync_in_place();
    }

    pub(crate) fn set_open(&mut self, open: bool, settings: &PlayerSettings) {
        self.listening_rebind = None;
        self.repeater.clear();
        self.stick.clear();
        self.pending_actions.clear();
        if open {
            self.settings = settings.clone();
            self.last_ui_scale_pct = self.settings.graphics.ui_scale_pct;
            self.last_resolved_glyphs =
                active_controller_glyphs(self.settings.input.controller_glyphs);
            let vp = self.viewport_size();
            self.last_viewport = vp;
            let bounds = OverlayBounds::for_viewport(vp, self.is_drawer());
            self.rect_lerp.snap(bounds.panel_rect);
            self.transition
                .set_open(true, self.settings.graphics.reduce_flashes);
            self.apply_panel_geometry();
            self.rebuild_tab();
            self.apply_panel_geometry();
            self.sync_transition_visuals();
            self.set_status(&tab_hint_text(self.nav.tab(), &self.settings));
            self.queue_chime(UiChime::Confirm, false);
        } else {
            self.transition
                .set_open(false, self.settings.graphics.reduce_flashes);
            self.sync_transition_visuals();
            self.set_status("");
        }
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

    pub(crate) fn take_pending_chime(&mut self) -> Option<UiChime> {
        self.pending_chime.take()
    }

    fn queue_action(&mut self, action: UiAction) {
        self.pending_actions.push_back(action);
    }

    fn queue_chime(&mut self, chime: UiChime, throttle: bool) {
        if throttle && self.chime_cooldown_s > 0.0 {
            return;
        }
        self.pending_chime = Some(chime);
        if throttle || matches!(chime, UiChime::FmPreview | UiChime::PsgPreview) {
            self.chime_cooldown_s = 0.065;
        }
    }

    fn close_with_cancel_chime(&mut self) {
        self.queue_chime(UiChime::Cancel, false);
        self.close();
    }

    fn close(&mut self) {
        self.listening_rebind = None;
        self.repeater.clear();
        self.stick.clear();
        self.transition
            .set_open(false, self.settings.graphics.reduce_flashes);
        self.sync_transition_visuals();
        self.set_status("");
    }

    fn close_clicked(&mut self) {
        self.queue_action(UiAction::Close);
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

    fn apply_panel_geometry(&mut self) {
        let rect = self.rect_lerp.current();
        let is_drawer = self.is_drawer();
        let eff = self.effective_row_scale(rect.size.x);
        let pad_x = if is_drawer { 18.0 } else { 24.0 } * eff;
        let pad_y = if is_drawer { 14.0 } else { 18.0 } * eff;
        let win_key = StyleCacheKey::from_layout(eff, is_drawer);
        if let Some(panel) = self.panel.as_mut() {
            panel.set_position(rect.position);
            panel.set_size(rect.size);
            if self.last_window_style != Some(win_key) {
                apply_window_style(panel, is_drawer, pad_x, pad_y, eff);
                self.last_window_style = Some(win_key);
            }
        }
        self.chrome.apply_scale(
            eff,
            self.tabs_box.as_mut(),
            self.rows_box.as_mut(),
            self.desc_pane.as_mut(),
            self.status_label.as_mut(),
            self.close_button.as_mut(),
        );
        if let Some(badge) = self.chrome.live_preview_badge.as_mut() {
            badge.set_visible(is_drawer);
        }
    }

    fn sync_transition_visuals(&mut self) {
        let visible = self.transition.is_visible();
        let alpha = self.transition.eased_alpha();
        let vp = self.viewport_size();
        let bounds = OverlayBounds::for_viewport(vp, self.is_drawer());
        let cur_rect = self.rect_lerp.current();
        let blur_rect = if self.is_drawer() {
            let right =
                (cur_rect.position.x + cur_rect.size.x).clamp(bounds.blur_rect.size.x, vp.x);
            Rect2::new(Vector2::ZERO, Vector2::new(right, vp.y))
        } else {
            bounds.blur_rect
        };
        if let Some(blur) = self.blur.as_mut() {
            blur.set_active(visible);
            if visible {
                blur.set_region(blur_rect, vp.x, bounds.scrim_tint);
                blur.set_intensity(alpha, bounds.scrim_tint);
            }
        }
        let is_drawer = self.is_drawer();
        let slide_y = if is_drawer {
            0.0
        } else {
            self.transition.slide_offset_px()
        };
        if let Some(holder) = self.panel_holder.as_mut() {
            holder.set_visible(visible);
            if visible {
                holder.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, alpha));
                holder.set_position(Vector2::new(0.0, slide_y));
            }
        }
    }

    fn rebuild_footer_and_close_label(&mut self, family: ControllerGlyphs) {
        self.last_resolved_glyphs = family;
        if let Some(close) = self.close_button.as_mut() {
            close.set_text(close_button_label(family));
        }
        let eff = self.effective_row_scale(self.rect_lerp.current().size.x);
        let is_drawer = self.is_drawer();
        let active_tab = self.nav.tab();
        if let Some(prompts_host) = self.footer_prompts.as_mut() {
            clear_children(prompts_host.upcast_mut::<godot::classes::Node>());
            let drawer_hints = [
                (PromptAction::PrevNextTab, "Tab"),
                (PromptAction::Navigate, "Move"),
                (PromptAction::Adjust, "Edit"),
                (PromptAction::Reset, "Reset"),
                (PromptAction::Cancel, "Close"),
            ];
            let controls_hints = [
                (PromptAction::PrevNextTab, "Tab"),
                (PromptAction::Navigate, "Move"),
                (PromptAction::Confirm, "Bind"),
                (PromptAction::Clear, "Clear 2"),
                (PromptAction::Reset, "Reset"),
                (PromptAction::Cancel, "Close"),
            ];
            let modal_hints = [
                (PromptAction::PrevNextTab, "Tab"),
                (PromptAction::Navigate, "Move"),
                (PromptAction::Adjust, "Edit"),
                (PromptAction::Reset, "Reset"),
                (PromptAction::Cancel, "Back"),
                (PromptAction::Options, "Close"),
            ];
            let strip = if is_drawer {
                build_prompt_footer(family, &drawer_hints, eff * 0.92)
            } else if active_tab == OptionsTab::Controls {
                build_prompt_footer(family, &controls_hints, eff)
            } else {
                build_prompt_footer(family, &modal_hints, eff)
            };
            prompts_host.add_child(&strip);
        }
    }

    pub(super) fn sync_active_glyphs(&mut self) {
        let family = active_controller_glyphs(self.settings.input.controller_glyphs);
        if family == self.last_resolved_glyphs {
            return;
        }
        self.rebuild_footer_and_close_label(family);
        if let Some(listen) = self.listening_rebind.as_ref() {
            let prompt = listen.listening_prompt(family);
            self.set_status(&prompt);
        } else if self.nav.tab() == OptionsTab::Controls {
            self.set_status(&tab_hint_text(OptionsTab::Controls, &self.settings));
        }
    }

    fn rebuild_tabs_and_footer(&mut self) {
        let owner = self.to_gd();
        let active_tab = self.nav.tab();
        let eff_scale = self.effective_row_scale(self.rect_lerp.current().size.x);
        self.style_cache.ensure_for(eff_scale, self.is_drawer());
        if let Some(tabs) = self.tabs_box.as_mut() {
            clear_children(tabs.upcast_mut::<godot::classes::Node>());
            self.tab_buttons.clear();
            for &tab in OptionsTab::ALL {
                let mut btn = Button::new_alloc();
                btn.set_text(tab.label());
                btn.set_focus_mode(FocusMode::NONE);
                self.style_cache
                    .apply_tab_button(&mut btn, tab == active_tab);
                let mut owner_clone = owner.clone();
                btn.signals().pressed().connect(move || {
                    owner_clone
                        .bind_mut()
                        .queue_action(UiAction::SelectTab(tab));
                });
                tabs.add_child(&btn);
                self.tab_buttons.push(btn);
            }
            self.last_styled_tab = Some(active_tab);
            self.tab_style_gen = self.style_cache.generation();
        }
        let family = active_controller_glyphs(self.settings.input.controller_glyphs);
        self.rebuild_footer_and_close_label(family);
    }

    fn sync_tab_button_styles(&mut self) {
        let active_tab = self.nav.tab();
        let cache_gen = self.style_cache.generation();
        if self.last_styled_tab == Some(active_tab) && self.tab_style_gen == cache_gen {
            return;
        }
        for (btn, &tab) in self.tab_buttons.iter_mut().zip(OptionsTab::ALL.iter()) {
            self.style_cache.apply_tab_button(btn, tab == active_tab);
        }
        self.last_styled_tab = Some(active_tab);
        self.tab_style_gen = cache_gen;
    }

    fn sync_focused_description_and_scroll(&mut self) {
        let focused = self.nav.focused_row();
        if let (Some(pane), Some(row)) = (self.desc_pane.as_mut(), self.current_rows.get(focused)) {
            pane.set_text(row.description);
        }
        if let (Some(scroll), Some(vis)) = (self.scroll.as_mut(), self.row_visuals.get(focused)) {
            scroll.ensure_control_visible(&vis.panel.clone().upcast::<Control>());
        }
    }

    fn sync_in_place(&mut self) {
        let monitor_count = detected_monitor_count();
        let tab = self.nav.tab();
        self.current_rows = rows_for_tab(&self.settings, tab, monitor_count);
        self.nav.clamp_row(self.current_rows.len());
        let eff_scale = self.effective_row_scale(self.rect_lerp.current().size.x);
        self.style_cache.ensure_for(eff_scale, self.is_drawer());
        let sync_ctx = RowSyncCtx {
            settings: &self.settings,
            focused_row: self.nav.focused_row(),
            focused_slot: self.nav.binding_slot(),
            listening: self.listening_rebind.as_ref(),
            scale: eff_scale,
            cache: &self.style_cache,
        };
        sync_rows_in_place(&mut self.row_visuals, &self.current_rows, &sync_ctx);
        self.sync_tab_button_styles();
        if let Some(row) = self.current_rows.get(self.nav.focused_row())
            && let Some(pane) = self.desc_pane.as_mut()
        {
            pane.set_text(row.description);
        }
        if self.last_ui_scale_pct != self.settings.graphics.ui_scale_pct {
            self.last_ui_scale_pct = self.settings.graphics.ui_scale_pct;
            self.rebuild_tab();
            self.apply_panel_geometry();
        } else {
            self.sync_active_glyphs();
        }
    }

    fn rebuild_tab(&mut self) {
        let monitor_count = detected_monitor_count();
        let tab = self.nav.tab();
        let scale = self.ui_scale();
        let is_drawer = self.is_drawer();
        let bounds = OverlayBounds::for_viewport(self.viewport_size(), is_drawer);
        let eff_scale = self.effective_row_scale(bounds.panel_rect.size.x);
        self.style_cache.ensure_for(eff_scale, is_drawer);
        let rows = rows_for_tab(&self.settings, tab, monitor_count);
        self.nav.clamp_row(rows.len());

        self.rebuild_tabs_and_footer();
        let owner = self.to_gd();
        if let Some(rows_box) = self.rows_box.as_mut() {
            let layout = RowBuildLayout {
                tab,
                rows: &rows,
                scale,
                is_drawer,
                panel_w: bounds.panel_rect.size.x,
            };
            let (visuals, meter) =
                build_tab_rows(rows_box, &owner, &self.settings, &layout, &self.style_cache);
            self.row_visuals = visuals;
            self.deadzone_meter = meter;
        }
        self.current_rows = rows;
        let sync_ctx = RowSyncCtx {
            settings: &self.settings,
            focused_row: self.nav.focused_row(),
            focused_slot: self.nav.binding_slot(),
            listening: self.listening_rebind.as_ref(),
            scale: eff_scale,
            cache: &self.style_cache,
        };
        sync_rows_in_place(&mut self.row_visuals, &self.current_rows, &sync_ctx);
        self.sync_focused_description_and_scroll();
    }

    fn switch_tab(&mut self, next_tab: OptionsTab) {
        if next_tab == self.nav.tab() {
            return;
        }
        self.listening_rebind = None;
        self.repeater.clear();
        let monitor_count = detected_monitor_count();
        let next_rows = rows_for_tab(&self.settings, next_tab, monitor_count);
        self.nav.select_tab(next_tab, next_rows.len());
        let vp = self.viewport_size();
        let next_bounds = OverlayBounds::for_viewport(vp, self.is_drawer());
        self.rect_lerp.set_target(
            next_bounds.panel_rect,
            self.settings.graphics.reduce_flashes,
        );
        self.set_status(&tab_hint_text(next_tab, &self.settings));
        self.rebuild_tab();
        self.apply_panel_geometry();
        self.sync_transition_visuals();
        self.queue_chime(UiChime::Confirm, false);
    }

    fn apply_step_or_activate(&mut self, row: usize, delta: i32, from_repeat: bool) {
        if let Some(RowControl::Binding { .. }) =
            self.current_rows.get(row).map(|spec| spec.control)
        {
            if delta != 0 {
                if self.nav.step_binding_slot(delta) {
                    self.sync_in_place();
                    self.queue_chime(UiChime::Move, true);
                }
                return;
            }
            if !from_repeat
                && let Some(effect) = start_rebind(self.nav.tab(), row, self.nav.binding_slot())
            {
                self.handle_effect(effect, row, false);
            }
            return;
        }
        if from_repeat
            && matches!(
                self.current_rows.get(row).map(|r| r.control),
                Some(RowControl::Toggle(_) | RowControl::ActionTrigger)
            )
        {
            return;
        }
        let monitor_count = detected_monitor_count();
        if let Some(effect) = activate_row(
            &mut self.settings,
            self.nav.tab(),
            row,
            delta,
            monitor_count,
        ) {
            self.handle_effect(effect, row, from_repeat);
        }
    }

    fn handle_effect(&mut self, effect: RowEffect, row: usize, from_repeat: bool) {
        match effect {
            RowEffect::GraphicsChanged
            | RowEffect::AudioChanged
            | RowEffect::GameplayChanged
            | RowEffect::InputChanged => {
                self.dirty.any = true;
            }
            RowEffect::PresetApplied(preset) => {
                self.dirty.any = true;
                self.dirty.window = true;
                self.set_status(&format!("Applied {} preset.", preset.label()));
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
                let listen = RebindListenState::new(action, slot);
                let family = active_controller_glyphs(self.settings.input.controller_glyphs);
                self.set_status(&listen.listening_prompt(family));
                self.listening_rebind = Some(listen);
                self.repeater.clear();
                self.sync_in_place();
                self.queue_chime(UiChime::Confirm, false);
                return;
            }
        }
        let chime = match audio_preview_for_row(self.nav.tab(), row) {
            Some(AudioPreviewKind::Fm) => UiChime::FmPreview,
            Some(AudioPreviewKind::Psg) => UiChime::PsgPreview,
            None => UiChime::Confirm,
        };
        self.queue_chime(
            chime,
            from_repeat || matches!(chime, UiChime::FmPreview | UiChime::PsgPreview),
        );
        self.sync_in_place();
    }

    fn process_action(&mut self, action: UiAction) {
        match action {
            UiAction::SelectTab(tab) => self.switch_tab(tab),
            UiAction::ResetTab => {
                let effect = reset_tab(&mut self.settings, self.nav.tab());
                self.dirty.any = true;
                if matches!(effect, RowEffect::WindowLayoutChanged) {
                    self.dirty.window = true;
                    self.dirty.window_size = true;
                }
                self.set_status(&format!(
                    "Reset {} tab to defaults.",
                    self.nav.tab().label()
                ));
                self.pending_toast = Some((
                    ToastTone::Info,
                    format!("{} Tab Reset", self.nav.tab().label()),
                    "Settings in this category restored to defaults.".to_owned(),
                ));
                self.queue_chime(UiChime::Confirm, false);
                self.sync_in_place();
            }
            UiAction::Close => self.close_with_cancel_chime(),
            UiAction::Row(RowUiAction::FocusDescription(desc)) => {
                if let Some(pane) = self.desc_pane.as_mut() {
                    pane.set_text(desc);
                }
            }
            UiAction::Row(RowUiAction::StepRow { row, delta }) => {
                self.nav.set_focused_row(row, self.current_rows.len());
                self.apply_step_or_activate(row, delta, false);
                self.sync_focused_description_and_scroll();
            }
            UiAction::Row(RowUiAction::StartRebind { row, slot }) => {
                self.nav.set_focused_row(row, self.current_rows.len());
                self.nav.set_binding_slot(slot);
                if let Some(effect) = start_rebind(self.nav.tab(), row, slot) {
                    self.handle_effect(effect, row, false);
                }
                self.sync_focused_description_and_scroll();
            }
            UiAction::Row(RowUiAction::ResetRow(row)) => {
                self.nav.set_focused_row(row, self.current_rows.len());
                if let Some(effect) = reset_one(&mut self.settings, self.nav.tab(), row) {
                    self.set_status("Restored default for selected option.");
                    self.handle_effect(effect, row, false);
                }
                self.sync_focused_description_and_scroll();
            }
        }
    }
}

#[godot_api]
impl ICanvasLayer for OptionsOverlay {
    fn ready(&mut self) {
        self.base_mut().set_layer(LAYER_OPTIONS);

        let vp = self.viewport_size();
        self.last_viewport = vp;
        let bounds = OverlayBounds::for_viewport(vp, self.is_drawer());
        let scale = self.ui_scale();
        self.rect_lerp.snap(bounds.panel_rect);

        let mut blur = BlurBackdrop::attach_to(&mut self.base_mut(), bounds.scrim_tint);
        blur.set_region(bounds.blur_rect, vp.x, bounds.scrim_tint);

        let mut col = VBoxContainer::new_alloc();
        col.set_h_size_flags(SizeFlags::EXPAND_FILL);
        col.set_v_size_flags(SizeFlags::EXPAND_FILL);
        col.add_theme_constant_override("separation", (8.0 * scale).round() as i32);

        let mut header_row = HBoxContainer::new_alloc();
        header_row.add_theme_constant_override("separation", 10);
        let mut title = styled_label_aligned(
            "OPTIONS",
            scaled_font(20, scale),
            TEXT_GOLD,
            false,
            HorizontalAlignment::LEFT,
        );
        title.set_h_size_flags(SizeFlags::EXPAND_FILL);
        header_row.add_child(&title);

        let mut badge = PanelContainer::new_alloc();
        badge.set_mouse_filter(godot::classes::control::MouseFilter::IGNORE);
        let badge_label = styled_label("LIVE PREVIEW ▸", scaled_font(11, scale), TEXT_CYAN, false);
        badge.add_child(&badge_label);
        header_row.add_child(&badge);
        col.add_child(&header_row);
        col.add_child(&divider());

        let mut tabs_box = HBoxContainer::new_alloc();
        tabs_box.set_h_size_flags(SizeFlags::EXPAND_FILL);
        tabs_box.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
        col.add_child(&tabs_box);

        let mut scroll = ScrollContainer::new_alloc();
        scroll.set_h_size_flags(SizeFlags::EXPAND_FILL);
        scroll.set_v_size_flags(SizeFlags::EXPAND_FILL);
        scroll.set_horizontal_scroll_mode(ScrollMode::DISABLED);

        let mut rows_box = VBoxContainer::new_alloc();
        rows_box.set_h_size_flags(SizeFlags::EXPAND_FILL);
        rows_box.add_theme_constant_override("separation", (6.0 * scale).round() as i32);
        scroll.add_child(&rows_box);
        col.add_child(&scroll);

        let desc_pane = DescriptionPane::create("Select a setting to customize.", scale);
        col.add_child(desc_pane.root());

        let mut status_label = styled_label_aligned(
            "",
            scaled_font(12, scale),
            TEXT_MUTED,
            true,
            HorizontalAlignment::LEFT,
        );
        status_label.set_h_size_flags(SizeFlags::EXPAND_FILL);
        status_label.set_visible(false);
        col.add_child(&status_label);

        let mut footer = HBoxContainer::new_alloc();
        footer.add_theme_constant_override("separation", (8.0 * scale).round() as i32);

        let mut reset_tab_btn = Button::new_alloc();
        reset_tab_btn.set_text("Reset Tab");
        reset_tab_btn.set_focus_mode(FocusMode::NONE);
        style_primary_button_scaled(&mut reset_tab_btn, scale);
        reset_tab_btn
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::reset_tab_clicked);
        footer.add_child(&reset_tab_btn);

        let mut close = Button::new_alloc();
        let init_family = active_controller_glyphs(self.settings.input.controller_glyphs);
        close.set_text(close_button_label(init_family));
        close.set_focus_mode(FocusMode::NONE);
        style_primary_button_scaled(&mut close, scale);
        close.set_h_size_flags(SizeFlags::EXPAND_FILL);
        close
            .signals()
            .pressed()
            .connect_other(&self.to_gd(), Self::close_clicked);
        footer.add_child(&close);
        col.add_child(&footer);

        let footer_prompts = HBoxContainer::new_alloc();
        col.add_child(&footer_prompts);

        let mut panel = PanelContainer::new_alloc();
        panel.add_child(&col);
        apply_window_style(
            &mut panel,
            self.is_drawer(),
            18.0 * scale,
            14.0 * scale,
            scale,
        );

        let mut holder = Control::new_alloc();
        holder.set_anchors_preset(LayoutPreset::FULL_RECT);
        holder.set_visible(false);
        holder.add_child(&panel);
        self.base_mut().add_child(&holder);

        self.blur = Some(blur);
        self.panel_holder = Some(holder);
        self.panel = Some(panel);
        self.chrome = OptionsChrome {
            root_col: Some(col),
            header_row: Some(header_row),
            title_label: Some(title),
            live_preview_badge: Some(badge),
            live_preview_label: Some(badge_label),
            footer_box: Some(footer),
            reset_tab_button: Some(reset_tab_btn),
            ..OptionsChrome::default()
        };
        self.tabs_box = Some(tabs_box);
        self.scroll = Some(scroll);
        self.rows_box = Some(rows_box);
        self.desc_pane = Some(desc_pane);
        self.status_label = Some(status_label);
        self.close_button = Some(close);
        self.footer_prompts = Some(footer_prompts);

        self.apply_panel_geometry();
        self.rebuild_tab();
        self.apply_panel_geometry();
    }

    fn process(&mut self, delta: f64) {
        let dt = delta as f32;
        if self.rebind_cooldown_s > 0.0 {
            self.rebind_cooldown_s = (self.rebind_cooldown_s - dt).max(0.0);
        }
        if self.chime_cooldown_s > 0.0 {
            self.chime_cooldown_s = (self.chime_cooldown_s - dt).max(0.0);
        }

        let vp = self.viewport_size();
        if self.is_open() && (vp - self.last_viewport).length_squared() > 0.5 {
            self.last_viewport = vp;
            let target = OverlayBounds::for_viewport(vp, self.is_drawer());
            self.rect_lerp.snap(target.panel_rect);
            self.rebuild_tab();
            self.apply_panel_geometry();
            self.sync_transition_visuals();
        }

        let anim_moved = self.transition.tick(dt);
        let rect_moved = self.rect_lerp.tick(dt);
        if rect_moved {
            self.apply_panel_geometry();
        }
        if anim_moved || rect_moved {
            self.sync_transition_visuals();
        }

        while let Some(action) = self.pending_actions.pop_front() {
            self.process_action(action);
        }

        if self.is_open() {
            self.sync_active_glyphs();
        }

        if self.is_open()
            && let Some(listen) = self.listening_rebind.as_mut()
        {
            let prev_secs = listen.remaining_secs_ceil();
            if listen.tick(dt) {
                self.cancel_rebind("Rebind timed out.");
            } else if listen.remaining_secs_ceil() != prev_secs {
                let family = active_controller_glyphs(self.settings.input.controller_glyphs);
                let prompt = listen.listening_prompt(family);
                self.set_status(&prompt);
                self.sync_in_place();
            }
        } else if self.is_open() {
            let focused = self.nav.focused_row();
            let accel = matches!(
                self.current_rows.get(focused).map(|r| r.control),
                Some(RowControl::Slider { .. })
            );
            let (dy, dx) = self.repeater.tick(dt, accel);
            if dy != 0 {
                let step = dy.signum();
                for _ in 0..dy.abs() {
                    self.move_vertical_and_sync(step, false);
                }
            }
            if dx != 0 {
                let step = dx.signum();
                for _ in 0..dx.abs() {
                    self.apply_step_or_activate(self.nav.focused_row(), step, true);
                }
            }
            if self.nav.tab() == OptionsTab::Controls {
                self.poll_deadzone_meter();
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
        if event.is_action("psiv_options") {
            return;
        }
        if self.handle_nav_input(&event)
            && let Some(mut vp) = self.base().get_viewport()
        {
            vp.set_input_as_handled();
        }
    }

    fn exit_tree(&mut self) {
        self.shutdown();
    }
}
