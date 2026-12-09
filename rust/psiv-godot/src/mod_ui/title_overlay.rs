//! Title-screen active mods indicator, save-profile mismatch notice banner,
//! and lightweight in-game Mods manager panel (#785).
//!
//! Only constructed when [`ModTitleState::needs_title_overlay`] is true, so
//! vanilla runs allocate zero nodes and preserve 100% retail title parity.

use std::path::PathBuf;

use godot::classes::box_container::AlignmentMode;
use godot::classes::control::{LayoutPreset, MouseFilter, SizeFlags};
use godot::classes::{
    Button, CanvasLayer, CenterContainer, Control, HBoxContainer, ICanvasLayer, Input, InputEvent,
    InputEventJoypadButton, InputEventJoypadMotion, InputEventKey, MarginContainer, PanelContainer,
    ScrollContainer,
};
use godot::global::{HorizontalAlignment, JoyAxis, JoyButton, Key};
use godot::prelude::*;
use psiv_data::ModUserSettings;
use psiv_data::settings::ControllerGlyphs;
use psiv_runtime::TitlePhase;

use crate::input_remap::{active_controller_glyphs, record_joypad_input, record_keyboard_input};
use crate::install::{self, Install, PackPaths, set_session_ignore_mods};
use crate::mod_ui::manager_state::{auto_sort_draft_settings, prevalidate_and_persist_draft};
use crate::mod_ui::title_overlay_layout::{
    ModModalLayout, ModRowEntry, OverlayNodes, build_mod_row_card, left_label, make_hbox,
    make_row_btn, make_vbox, set_margins, set_vis,
};
use crate::mod_ui::{
    ModRowStatus, ModTitleState, apply_mod_move_to_user_settings,
    apply_mod_toggle_to_user_settings, build_mod_list_with_profile, count_discovered_mods,
    format_active_mods_banner, format_mods_button_label, format_save_profile_notice,
    title_hud_visibility, toggle_mod_in_source,
};
use crate::options_ui::StickAxisState;
use crate::settings_store::SettingsStore;
use crate::shell_ui::{
    BORDER_FOCUS, BORDER_GLASS, BlurBackdrop, LAYER_TITLE_MODS, OverlayBounds, PanelTransition,
    PromptAction, TEXT_BODY, TEXT_CYAN, TEXT_ERROR, TEXT_GOLD, TEXT_MUTED, ToastTone,
    apply_row_card_style, apply_window_style, build_prompt_footer, clear_children, compact_card,
    divider, joy_button_prompt_action, scaled_font, style_compact_button,
    style_primary_button_scaled, styled_label, styled_label_aligned,
};

pub(crate) use crate::mod_ui::title_overlay_layout::RowFocusKind;

/// Pure focus and selection tracker for `TitleModsOverlay` so rebuilding rows
/// on enable/disable or load-order moves restores focus onto the same mod row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModListNav {
    selected_index: usize,
    tracked_mod_id: Option<String>,
    focus_kind: RowFocusKind,
}

impl ModListNav {
    pub(crate) const fn selected_index(&self) -> usize {
        self.selected_index
    }

    pub(crate) const fn focus_kind(&self) -> RowFocusKind {
        self.focus_kind
    }

    pub(crate) fn track_action(&mut self, mod_id: &str, focus_kind: RowFocusKind) {
        self.tracked_mod_id = Some(mod_id.to_owned());
        self.focus_kind = focus_kind;
    }

    /// Reconciles selection against rebuilt `row_ids`, following the tracked
    /// mod ID to its new index when reordered.
    pub(crate) fn sync_rows(&mut self, row_ids: &[String]) -> Option<usize> {
        if row_ids.is_empty() {
            self.selected_index = 0;
            self.tracked_mod_id = None;
            return None;
        }
        if let Some(tracked) = self.tracked_mod_id.as_deref()
            && let Some(idx) = row_ids.iter().position(|id| id == tracked)
        {
            self.selected_index = idx;
            return Some(idx);
        }
        self.selected_index = self.selected_index.min(row_ids.len() - 1);
        self.tracked_mod_id = Some(row_ids[self.selected_index].clone());
        Some(self.selected_index)
    }

    /// Moves selection up or down with wrap-around across `row_ids`.
    pub(crate) fn move_selection(&mut self, delta: i32, row_ids: &[String]) -> bool {
        if row_ids.is_empty() || delta == 0 {
            return false;
        }
        let prev = self.selected_index.min(row_ids.len() - 1);
        let next =
            (prev as isize + delta.signum() as isize).rem_euclid(row_ids.len() as isize) as usize;
        self.selected_index = next;
        self.tracked_mod_id = Some(row_ids[next].clone());
        self.focus_kind = RowFocusKind::Toggle;
        next != prev
    }
}

/// Controller command dispatched while the Installed Mods modal is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModModalCommand {
    Close,
    MoveSelection(i32),
    ToggleSelected,
    MoveOrder(isize),
    ApplyAndReload,
}

/// Pure joypad button -> Mods modal command mapper honoring controller face layout.
pub(crate) fn mod_modal_joy_command(
    glyphs: ControllerGlyphs,
    btn: JoyButton,
) -> Option<ModModalCommand> {
    if let Some(action) = joy_button_prompt_action(glyphs, btn) {
        return match action {
            PromptAction::Cancel => Some(ModModalCommand::Close),
            PromptAction::Confirm => Some(ModModalCommand::ToggleSelected),
            PromptAction::Reset => Some(ModModalCommand::ApplyAndReload),
            _ => None,
        };
    }
    match btn {
        JoyButton::DPAD_UP => Some(ModModalCommand::MoveSelection(-1)),
        JoyButton::DPAD_DOWN => Some(ModModalCommand::MoveSelection(1)),
        JoyButton::LEFT_SHOULDER | JoyButton::DPAD_LEFT => Some(ModModalCommand::MoveOrder(-1)),
        JoyButton::RIGHT_SHOULDER | JoyButton::DPAD_RIGHT => Some(ModModalCommand::MoveOrder(1)),
        JoyButton::START => Some(ModModalCommand::ApplyAndReload),
        _ => None,
    }
}

enum PendingAction {
    Toggle(PathBuf, String, bool),
    MoveOrder(Vec<String>, String, isize),
}

#[derive(Default)]
struct ModalState {
    notice_dismissed: bool,
    modal_open: bool,
    on_demand_open: bool,
    pending_reload: bool,
    can_reload: bool,
    draft_user_mods: ModUserSettings,
    pending_toast: Option<(ToastTone, String, String)>,
    pending_action: Option<PendingAction>,
    nav: ModListNav,
    stick: StickAxisState,
    row_entries: Vec<ModRowEntry>,
    ordered_ids: Vec<String>,
    m_key_down: bool,
    esc_key_down: bool,
}

fn make_bound_btn(
    label: &str,
    primary: bool,
    scale: f32,
    owner: &Gd<TitleModsOverlay>,
    handler: fn(&mut TitleModsOverlay),
) -> Gd<Button> {
    let mut btn = Button::new_alloc();
    btn.set_text(label);
    if primary {
        style_primary_button_scaled(&mut btn, scale);
    } else {
        style_compact_button(&mut btn, scale);
    }
    btn.signals().pressed().connect_other(owner, handler);
    btn
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct TitleModsOverlay {
    base: Base<CanvasLayer>,
    state: ModTitleState,
    phase: TitlePhase,
    transition: PanelTransition,
    last_glyphs: ControllerGlyphs,
    ui_scale_pct: u8,
    last_viewport: Vector2,
    modal: ModalState,
    ui: OverlayNodes,
}

impl TitleModsOverlay {
    pub(crate) fn create(state: ModTitleState) -> Gd<Self> {
        let draft_user_mods = state.user_mods.clone();
        Gd::from_init_fn(|base| Self {
            base,
            state,
            phase: TitlePhase::Sega,
            transition: PanelTransition::new_closed(),
            last_glyphs: ControllerGlyphs::Keyboard,
            ui_scale_pct: 100,
            last_viewport: Vector2::new(1280.0, 800.0),
            modal: ModalState {
                draft_user_mods,
                ..ModalState::default()
            },
            ui: OverlayNodes::default(),
        })
    }

    pub(crate) fn take_pending_toast(&mut self) -> Option<(ToastTone, String, String)> {
        self.modal.pending_toast.take()
    }

    pub(crate) fn set_ui_scale_pct(&mut self, ui_scale_pct: u8) {
        if self.ui_scale_pct == ui_scale_pct {
            return;
        }
        self.ui_scale_pct = ui_scale_pct;
        self.sync_modal_geometry();
        self.sync_prompt_footer(true);
        if self.modal.modal_open {
            self.rebuild_modal_rows();
        }
    }

    pub(crate) fn open_modal(&mut self) {
        self.modal.on_demand_open = true;
        self.show_modal();
    }

    pub(crate) fn is_modal_open(&self) -> bool {
        self.modal.modal_open
    }

    pub(crate) fn sync_phase(&mut self, phase: TitlePhase) {
        self.phase = phase;
        self.refresh_visibility();
    }

    fn hud_visibility(&self) -> crate::mod_ui::TitleHudVisibility {
        title_hud_visibility(
            self.phase,
            &self.state.active_mods,
            self.state.discovered_count,
            &self.state.source,
            self.state.save_notice.as_ref(),
            self.modal.notice_dismissed,
        )
    }

    fn viewport_size(&self) -> Vector2 {
        self.base()
            .get_viewport()
            .map_or(Vector2::new(1280.0, 800.0), |vp| vp.get_visible_rect().size)
    }

    fn current_layout(&self) -> ModModalLayout {
        ModModalLayout::for_viewport(self.viewport_size(), self.ui_scale_pct)
    }

    fn show_modal(&mut self) {
        self.modal.modal_open = true;
        self.modal.draft_user_mods = self.state.user_mods.clone();
        self.modal.pending_reload = false;
        self.modal.stick.clear();
        self.set_modal_status("", TEXT_CYAN);
        self.sync_modal_geometry();
        self.sync_prompt_footer(true);
        self.rebuild_modal_rows();
        self.refresh_visibility();
        self.restore_modal_focus();
    }

    fn sync_modal_geometry(&mut self) {
        let vp = self.viewport_size();
        self.last_viewport = vp;
        let layout = ModModalLayout::for_viewport(vp, self.ui_scale_pct);
        self.ui.apply_layout(layout, vp.x);
    }

    fn sync_transition_visuals(&mut self) {
        let visible = self.transition.is_visible();
        let alpha = self.transition.eased_alpha();
        let vp = self.viewport_size();
        let bounds = OverlayBounds::for_viewport(vp, false);
        if let Some(blur) = self.ui.modal_blur.as_mut() {
            blur.set_active(visible);
            if visible {
                blur.set_region(bounds.blur_rect, vp.x, bounds.scrim_tint);
                blur.set_intensity(alpha, bounds.scrim_tint);
            }
        }
        if let Some(host) = self.ui.modal_host.as_mut() {
            host.set_visible(visible);
            if visible {
                host.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, alpha));
                host.set_position(Vector2::new(0.0, self.transition.slide_offset_px()));
            }
        }
    }

    fn refresh_visibility(&mut self) {
        let vis = self.hud_visibility();
        if !vis.show_mods_button && !self.modal.on_demand_open && self.modal.modal_open {
            self.modal.modal_open = false;
        }
        self.transition.set_open(self.modal.modal_open, false);
        set_vis(
            &mut self.ui.hud_bar,
            vis.show_active_mods_banner || vis.show_mods_button,
        );
        set_vis(&mut self.ui.active_banner, vis.show_active_mods_banner);
        set_vis(&mut self.ui.mods_button, vis.show_mods_button);
        set_vis(
            &mut self.ui.notice_container,
            vis.show_save_notice && !self.modal.modal_open,
        );
        self.sync_transition_visuals();
    }

    fn on_open_mods(&mut self) {
        if self.modal.modal_open {
            self.close_modal();
        } else {
            self.show_modal();
        }
    }

    fn close_modal(&mut self) {
        self.modal.modal_open = false;
        self.modal.on_demand_open = false;
        self.modal.stick.clear();
        self.refresh_visibility();
    }

    fn sync_prompt_footer(&mut self, force: bool) {
        let family = active_controller_glyphs(ControllerGlyphs::Auto);
        if !force && family == self.last_glyphs {
            return;
        }
        self.last_glyphs = family;
        let scale = self.current_layout().scale;
        let hints: &[(PromptAction, &str)] = match family {
            ControllerGlyphs::Auto | ControllerGlyphs::Keyboard => &[
                (PromptAction::Mods, "Toggle Mods"),
                (PromptAction::Navigate, "Move"),
                (PromptAction::Confirm, "Toggle"),
                (PromptAction::Cancel, "Close"),
            ],
            _ => &[
                (PromptAction::Navigate, "Move"),
                (PromptAction::Confirm, "Toggle"),
                (PromptAction::PrevNextTab, "Order"),
                (PromptAction::Reset, "Apply"),
                (PromptAction::Cancel, "Close"),
            ],
        };
        if let Some(host) = self.ui.footer_prompts.as_mut() {
            clear_children(host.upcast_mut::<godot::classes::Node>());
            host.add_child(&build_prompt_footer(family, hints, scale));
        }
    }

    fn restore_modal_focus(&mut self) {
        let selected = self.modal.nav.selected_index();
        let focus_kind = self.modal.nav.focus_kind();
        let mut focused = false;
        let mut visible_panel = None;
        if let Some(entry) = self.modal.row_entries.get_mut(selected) {
            visible_panel = Some(entry.panel.clone().upcast::<Control>());
            if let Some(btn) = entry.focus_button(focus_kind) {
                btn.grab_focus();
                focused = true;
            }
        }
        if !focused
            && let Some(btn) = self
                .modal
                .can_reload
                .then_some(self.ui.reload_button.as_mut())
                .flatten()
                .or(self.ui.close_button.as_mut())
        {
            btn.grab_focus();
        }
        if let (Some(scroll), Some(panel)) = (self.ui.modal_scroll.as_mut(), visible_panel) {
            scroll.ensure_control_visible(&panel);
        }
    }

    fn sync_row_selection_visuals(&mut self) {
        let selected = self.modal.nav.selected_index();
        let scale = self.current_layout().scale;
        for (idx, entry) in self.modal.row_entries.iter_mut().enumerate() {
            apply_row_card_style(
                &mut entry.panel,
                idx == selected,
                12.0 * scale,
                8.0 * scale,
                scale,
            );
        }
        self.restore_modal_focus();
    }

    fn dispatch_modal_command(&mut self, cmd: ModModalCommand) {
        match cmd {
            ModModalCommand::Close => self.close_modal(),
            ModModalCommand::MoveSelection(delta) => {
                let ids: Vec<String> = self
                    .modal
                    .row_entries
                    .iter()
                    .map(|e| e.id.clone())
                    .collect();
                if self.modal.nav.move_selection(delta, &ids) {
                    self.sync_row_selection_visuals();
                }
            }
            ModModalCommand::ToggleSelected => {
                if let Some(entry) = self.modal.row_entries.get(self.modal.nav.selected_index())
                    && let Some((mod_dir, next_enabled)) = entry.toggle_target.clone()
                {
                    self.queue_toggle(mod_dir, entry.id.clone(), next_enabled);
                }
            }
            ModModalCommand::MoveOrder(delta) => {
                if let Some(entry) = self.modal.row_entries.get(self.modal.nav.selected_index())
                    && ((delta < 0 && entry.up_btn.is_some())
                        || (delta > 0 && entry.dn_btn.is_some()))
                {
                    let ids = self.modal.ordered_ids.clone();
                    self.queue_move(ids, entry.id.clone(), delta);
                }
            }
            ModModalCommand::ApplyAndReload if self.modal.can_reload => self.on_apply_and_reload(),
            ModModalCommand::ApplyAndReload => {}
        }
    }

    fn on_dismiss_notice(&mut self) {
        self.modal.notice_dismissed = true;
        self.refresh_visibility();
    }

    fn on_rescan(&mut self) {
        self.state.discovered_count = count_discovered_mods(&self.state.source);
        self.rebuild_modal_rows();
        let count = self.state.discovered_count;
        self.set_modal_status(
            &format!("Rescanned mods folder ({count} mod(s))."),
            TEXT_CYAN,
        );
    }

    fn on_auto_sort(&mut self) {
        match auto_sort_draft_settings(&self.state.source, &mut self.modal.draft_user_mods) {
            Ok(_) => {
                self.set_modal_status(
                    "Auto-sorted load order by dependencies. Choose Apply & Reload to apply.",
                    TEXT_CYAN,
                );
                self.rebuild_modal_rows();
            }
            Err(err) => {
                self.set_modal_status(&err, TEXT_ERROR);
                self.modal.pending_toast =
                    Some((ToastTone::Warning, "Auto-Sort Failed".to_owned(), err));
            }
        }
    }

    fn on_apply_and_reload(&mut self) {
        let install = Install::current();
        let (selected, _) = install::pack_directory(&install);
        let base_pack = PackPaths::of(selected).read;
        let settings_store = SettingsStore::load(&install);
        let draft = self.modal.draft_user_mods.sanitized();

        match prevalidate_and_persist_draft(
            &base_pack,
            &self.state.source,
            &draft,
            settings_store.path(),
        ) {
            Ok(saved_in_settings) => {
                if !saved_in_settings {
                    for entry in &self.modal.row_entries {
                        if let Some((dir, next_enabled)) = entry.toggle_target.as_ref() {
                            let desired = !*next_enabled;
                            if let Err(err) = toggle_mod_in_source(&self.state.source, dir, desired)
                            {
                                self.set_modal_status(&err, TEXT_ERROR);
                                return;
                            }
                        }
                    }
                }
                self.state.user_mods = draft;
                godot_print!("title mods: pre-validated mod changes; reloading");
                set_session_ignore_mods(false);
                self.base_mut().get_tree().reload_current_scene();
            }
            Err(err) => {
                godot_error!("title mods: pre-validation failed (settings kept intact): {err}");
                self.set_modal_status(&err, TEXT_ERROR);
                self.modal.pending_toast =
                    Some((ToastTone::Warning, "Mod Validation Failed".to_owned(), err));
            }
        }
    }

    fn queue_toggle(&mut self, mod_dir: PathBuf, mod_id: String, enabled: bool) {
        self.modal.nav.track_action(&mod_id, RowFocusKind::Toggle);
        self.modal.pending_action = Some(PendingAction::Toggle(mod_dir, mod_id, enabled));
    }

    fn queue_move(&mut self, ordered_ids: Vec<String>, mod_id: String, delta: isize) {
        let kind = if delta < 0 {
            RowFocusKind::MoveUp
        } else {
            RowFocusKind::MoveDown
        };
        self.modal.nav.track_action(&mod_id, kind);
        self.modal.pending_action = Some(PendingAction::MoveOrder(ordered_ids, mod_id, delta));
    }

    fn apply_pending_action(&mut self) {
        let Some(action) = self.modal.pending_action.take() else {
            return;
        };
        match action {
            PendingAction::Toggle(_mod_dir, mod_id, enabled) => {
                let verb = if enabled { "Enabled" } else { "Disabled" };
                apply_mod_toggle_to_user_settings(
                    &mut self.modal.draft_user_mods,
                    &mod_id,
                    enabled,
                );
                self.set_modal_status(
                    &format!(
                        "{verb} `{mod_id}` in draft. Choose Apply & Reload to validate and apply."
                    ),
                    TEXT_CYAN,
                );
                self.rebuild_modal_rows();
            }
            PendingAction::MoveOrder(ordered_ids, mod_id, delta) => {
                if !apply_mod_move_to_user_settings(
                    &mut self.modal.draft_user_mods,
                    &ordered_ids,
                    &mod_id,
                    delta,
                ) {
                    return;
                }
                self.set_modal_status(
                    &format!("Staged load order for `{mod_id}`. Choose Apply & Reload to validate and apply."),
                    TEXT_CYAN,
                );
                self.rebuild_modal_rows();
            }
        }
    }

    fn set_modal_status(&mut self, text: &str, color: Color) {
        if let Some(label) = self.ui.modal_status.as_mut() {
            label.set_text(text);
            label.add_theme_color_override("font_color", color);
            label.set_visible(!text.is_empty());
        }
    }

    fn rebuild_modal_rows(&mut self) {
        let scale = self.current_layout().scale;
        let list_view = build_mod_list_with_profile(
            &self.state.source,
            &self.state.active_mods,
            &self.modal.draft_user_mods,
            self.modal.pending_reload,
            self.state.save_dir.as_deref(),
        );
        let ordered_ids: Vec<String> = list_view
            .rows
            .iter()
            .filter(|r| r.status != ModRowStatus::Invalid)
            .map(|r| r.id.clone())
            .collect();
        let row_ids: Vec<String> = list_view.rows.iter().map(|r| r.id.clone()).collect();
        let selected_idx = self.modal.nav.sync_rows(&row_ids);
        self.modal.ordered_ids = ordered_ids.clone();
        self.modal.can_reload = list_view.can_reload;
        self.modal.row_entries.clear();
        let owner = self.to_gd();
        if let Some(rows_box) = self.ui.modal_rows.as_mut() {
            clear_children(rows_box.upcast_mut::<godot::classes::Node>());
            rows_box.add_child(&left_label(
                &list_view.source_summary,
                scaled_font(14, scale),
                TEXT_CYAN,
            ));
            rows_box.add_child(&left_label(
                &list_view.save_profile_label,
                scaled_font(13, scale),
                TEXT_GOLD,
            ));
            if let Some(summary) = &list_view.advisory_summary {
                let col = if list_view.has_blocking_advisories {
                    TEXT_ERROR
                } else {
                    TEXT_GOLD
                };
                rows_box.add_child(&left_label(summary, scaled_font(13, scale), col));
            }
            if let Some(note) = &list_view.read_only_note {
                rows_box.add_child(&left_label(note, scaled_font(14, scale), TEXT_MUTED));
            }
            if list_view.rows.is_empty() {
                rows_box.add_child(&styled_label(
                    "No mods found in this folder.",
                    scaled_font(15, scale),
                    TEXT_MUTED,
                    true,
                ));
            }
            for (row_idx, row) in list_view.rows.into_iter().enumerate() {
                let entry = build_mod_row_card(
                    row,
                    selected_idx == Some(row_idx),
                    scale,
                    |enabled, lbl, id, delta| {
                        enabled.then(|| {
                            let (mut o, ids, id_own) =
                                (owner.clone(), ordered_ids.clone(), id.to_owned());
                            make_row_btn(lbl, scale, move || {
                                o.bind_mut().queue_move(ids.clone(), id_own.clone(), delta);
                            })
                        })
                    },
                    |dir, id, next| {
                        let mut o = owner.clone();
                        let lbl = if next { "Enable" } else { "Disable" };
                        make_row_btn(lbl, scale, move || {
                            o.bind_mut().queue_toggle(dir.clone(), id.clone(), next);
                        })
                    },
                );
                rows_box.add_child(&entry.panel);
                self.modal.row_entries.push(entry);
            }
        }
        if let Some(rescan) = self.ui.rescan_button.as_mut() {
            rescan.set_visible(list_view.can_rescan);
        }
        if let Some(auto_sort) = self.ui.auto_sort_button.as_mut() {
            auto_sort.set_visible(list_view.can_auto_sort);
        }
        if let Some(reload) = self.ui.reload_button.as_mut() {
            reload.set_visible(list_view.can_reload);
        }
        if self.modal.modal_open {
            self.restore_modal_focus();
        }
    }

    fn build_hud_bar(&mut self, layout: ModModalLayout) {
        let s = layout.scale;
        let mut margin = MarginContainer::new_alloc();
        margin.set_anchors_preset(LayoutPreset::TOP_WIDE);
        margin.set_mouse_filter(MouseFilter::PASS);
        let m = layout.hud_margin;
        set_margins(&mut margin, [m, m, m, 0]);

        let mut row = HBoxContainer::new_alloc();
        row.set_mouse_filter(MouseFilter::PASS);
        row.add_theme_constant_override("separation", (10.0 * s).round() as i32);

        let label = format_mods_button_label(
            &self.state.active_mods,
            self.state.discovered_count,
            &self.state.source,
        );
        let mods_btn = make_bound_btn(&label, false, s, &self.to_gd(), Self::on_open_mods);
        row.add_child(&mods_btn);

        if let Some(text) = format_active_mods_banner(&self.state.active_mods) {
            let lbl = styled_label_aligned(
                &text,
                scaled_font(14, s),
                TEXT_GOLD,
                false,
                HorizontalAlignment::LEFT,
            );
            let mut badge = compact_card(&lbl, 12.0 * s, 6.0 * s, BORDER_GLASS);
            badge.set_mouse_filter(MouseFilter::IGNORE);
            row.add_child(&badge);
            self.ui.active_banner = Some(badge);
            self.ui.active_banner_label = Some(lbl);
        }

        margin.add_child(&row);
        margin.set_visible(false);
        self.base_mut().add_child(&margin);
        self.ui.hud_bar = Some(margin);
        self.ui.hud_row = Some(row);
        self.ui.mods_button = Some(mods_btn);
    }

    fn build_save_notice_banner(&mut self, layout: ModModalLayout) {
        let Some(view) = self
            .state
            .save_notice
            .as_ref()
            .and_then(format_save_profile_notice)
        else {
            return;
        };
        let s = layout.scale;
        let mut margin = MarginContainer::new_alloc();
        margin.set_anchors_preset(LayoutPreset::FULL_RECT);
        margin.set_mouse_filter(MouseFilter::IGNORE);
        let mx = (24.0 * s).round().clamp(12.0, 48.0) as i32;
        let my = (12.0 * s).round().clamp(8.0, 28.0) as i32;
        set_margins(&mut margin, [mx, mx, my, my]);

        let mut bottom = make_vbox(0, true);
        bottom.set_alignment(AlignmentMode::END);
        bottom.set_v_size_flags(SizeFlags::EXPAND_FILL);
        bottom.set_mouse_filter(MouseFilter::IGNORE);

        let mut center = CenterContainer::new_alloc();
        center.set_mouse_filter(MouseFilter::IGNORE);

        let mut hbox = make_hbox((14.0 * s).round() as i32, true);
        let mut text_col = make_vbox((3.0 * s).round().max(1.0) as i32, false);
        text_col.set_custom_minimum_size(Vector2::new(layout.notice_text_width, 0.0));
        let title_lbl = left_label(&view.title, scaled_font(15, s), TEXT_GOLD);
        let detail_lbl = left_label(&view.details.join("  ·  "), scaled_font(13, s), TEXT_BODY);
        text_col.add_child(&title_lbl);
        text_col.add_child(&detail_lbl);
        hbox.add_child(&text_col);
        let ok_btn = make_bound_btn("OK", false, s, &self.to_gd(), Self::on_dismiss_notice);
        hbox.add_child(&ok_btn);

        let card = compact_card(&hbox, 16.0 * s, 8.0 * s, BORDER_FOCUS);
        center.add_child(&card);
        bottom.add_child(&center);
        margin.add_child(&bottom);
        margin.set_visible(false);
        self.base_mut().add_child(&margin);
        self.ui.notice_container = Some(margin);
        self.ui.notice_card = Some(card);
        self.ui.notice_hbox = Some(hbox);
        self.ui.notice_text_col = Some(text_col);
        self.ui.notice_title = Some(title_lbl);
        self.ui.notice_detail = Some(detail_lbl);
        self.ui.notice_ok_btn = Some(ok_btn);
    }

    fn build_modal_panel(&mut self, layout: ModModalLayout, vp_x: f32) {
        let s = layout.scale;
        let mut blur = BlurBackdrop::attach_to(&mut self.base_mut(), layout.bounds.scrim_tint);
        blur.set_region(layout.bounds.blur_rect, vp_x, layout.bounds.scrim_tint);

        let mut col = make_vbox((12.0 * s).round() as i32, false);
        col.set_custom_minimum_size(Vector2::new(layout.col_width, 0.0));
        let title = styled_label("INSTALLED MODS", scaled_font(21, s), TEXT_GOLD, false);
        col.add_child(&title);
        col.add_child(&divider());

        let mut scroll = ScrollContainer::new_alloc();
        scroll.set_custom_minimum_size(Vector2::new(layout.scroll_width, layout.scroll_height));
        scroll.set_h_size_flags(SizeFlags::EXPAND_FILL);
        let rows_box = make_vbox((8.0 * s).round() as i32, true);
        scroll.add_child(&rows_box);
        col.add_child(&scroll);

        let mut status = styled_label("", scaled_font(14, s), TEXT_CYAN, true);
        status.set_visible(false);
        col.add_child(&status);

        let mut footer = make_hbox((12.0 * s).round() as i32, true);
        let owner = self.to_gd();
        let rescan = make_bound_btn("Rescan", false, s, &owner, Self::on_rescan);
        let mut auto_sort = make_bound_btn("Auto-Sort", false, s, &owner, Self::on_auto_sort);
        auto_sort.set_visible(false);
        let mut reload =
            make_bound_btn("Apply & Reload", true, s, &owner, Self::on_apply_and_reload);
        reload.set_visible(false);
        let close = make_bound_btn("Close", true, s, &owner, Self::close_modal);
        footer.add_child(&rescan);
        footer.add_child(&auto_sort);
        footer.add_child(&reload);
        footer.add_child(&close);
        col.add_child(&footer);

        let footer_prompts = HBoxContainer::new_alloc();
        col.add_child(&footer_prompts);

        let mut modal_panel = PanelContainer::new_alloc();
        modal_panel.add_child(&col);
        apply_window_style(&mut modal_panel, false, layout.pad_x, layout.pad_y, s);

        let mut center = CenterContainer::new_alloc();
        center.set_anchors_preset(LayoutPreset::FULL_RECT);
        center.add_child(&modal_panel);
        let mut holder = Control::new_alloc();
        holder.set_anchors_preset(LayoutPreset::FULL_RECT);
        holder.set_visible(false);
        holder.add_child(&center);
        self.base_mut().add_child(&holder);

        self.ui.modal_blur = Some(blur);
        self.ui.modal_host = Some(holder);
        self.ui.modal_panel = Some(modal_panel);
        self.ui.modal_col = Some(col);
        self.ui.modal_title = Some(title);
        self.ui.modal_scroll = Some(scroll);
        self.ui.modal_rows = Some(rows_box);
        self.ui.modal_status = Some(status);
        self.ui.modal_footer = Some(footer);
        self.ui.rescan_button = Some(rescan);
        self.ui.auto_sort_button = Some(auto_sort);
        self.ui.reload_button = Some(reload);
        self.ui.close_button = Some(close);
        self.ui.footer_prompts = Some(footer_prompts);
        self.sync_prompt_footer(true);
    }
}

#[godot_api]
impl ICanvasLayer for TitleModsOverlay {
    fn ready(&mut self) {
        self.base_mut().set_layer(LAYER_TITLE_MODS);
        let vp = self.viewport_size();
        self.last_viewport = vp;
        let layout = ModModalLayout::for_viewport(vp, self.ui_scale_pct);
        self.build_hud_bar(layout);
        self.build_save_notice_banner(layout);
        self.build_modal_panel(layout, vp.x);
        self.refresh_visibility();
    }

    fn process(&mut self, delta: f64) {
        let vp = self.viewport_size();
        if (vp - self.last_viewport).length_squared() > 0.5 {
            self.sync_modal_geometry();
            self.sync_prompt_footer(true);
            if self.modal.modal_open {
                self.rebuild_modal_rows();
                self.sync_transition_visuals();
            }
        }
        if self.transition.tick(delta as f32) {
            self.sync_transition_visuals();
        }
        self.apply_pending_action();

        let mut m_pressed = false;
        let input = Input::singleton();
        let m_down = input.is_physical_key_pressed(Key::M);
        if m_down && !self.modal.m_key_down {
            m_pressed = true;
        }
        self.modal.m_key_down = m_down;
        let esc_down = input.is_physical_key_pressed(Key::ESCAPE);
        let esc_pressed = esc_down && !self.modal.esc_key_down;
        self.modal.esc_key_down = esc_down;
        if self.hud_visibility().show_mods_button && m_pressed {
            self.on_open_mods();
        } else if self.modal.modal_open && esc_pressed {
            self.close_modal();
        }
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        let mut handled = false;
        if let Ok(key_ev) = event.clone().try_cast::<InputEventKey>() {
            if key_ev.is_pressed() && !key_ev.is_echo() {
                record_keyboard_input();
                self.sync_prompt_footer(false);
            }
        } else if let Ok(btn_ev) = event.clone().try_cast::<InputEventJoypadButton>() {
            if btn_ev.is_pressed() {
                record_joypad_input();
                self.sync_prompt_footer(false);
                if self.modal.modal_open
                    && let Some(cmd) = mod_modal_joy_command(
                        active_controller_glyphs(ControllerGlyphs::Auto),
                        btn_ev.get_button_index(),
                    )
                {
                    self.dispatch_modal_command(cmd);
                    handled = true;
                }
            }
        } else if let Ok(axis_ev) = event.try_cast::<InputEventJoypadMotion>()
            && matches!(axis_ev.get_axis(), JoyAxis::LEFT_X | JoyAxis::LEFT_Y)
        {
            let dev = axis_ev.get_device();
            let input = Input::singleton();
            let (dx, dy) = self.modal.stick.update(
                input.get_joy_axis(dev, JoyAxis::LEFT_X),
                input.get_joy_axis(dev, JoyAxis::LEFT_Y),
            );
            if dx.is_some_and(|d| d != 0) || dy.is_some_and(|d| d != 0) {
                record_joypad_input();
                self.sync_prompt_footer(false);
            }
            if self.modal.modal_open {
                if let Some(d) = dy.filter(|&d| d != 0) {
                    self.dispatch_modal_command(ModModalCommand::MoveSelection(i32::from(d)));
                    handled = true;
                }
                if let Some(d) = dx.filter(|&d| d != 0) {
                    self.dispatch_modal_command(ModModalCommand::MoveOrder(isize::from(d)));
                    handled = true;
                }
            }
        }
        if handled && let Some(mut vp) = self.base().get_viewport() {
            vp.set_input_as_handled();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_list_nav_restores_focus_and_follows_reordered_mod_rows() {
        let mut nav = ModListNav::default();
        let rows = ["alpha", "beta", "gamma"].map(String::from);
        assert_eq!(nav.sync_rows(&rows), Some(0));
        assert!(nav.move_selection(1, &rows) && nav.selected_index() == 1);
        assert!(nav.move_selection(-1, &rows) && nav.selected_index() == 0);
        assert!(nav.move_selection(-1, &rows) && nav.selected_index() == 2);

        nav.track_action("gamma", RowFocusKind::MoveUp);
        let moved = ["alpha", "gamma", "beta"].map(String::from);
        assert_eq!(nav.sync_rows(&moved), Some(1));
        assert_eq!(nav.focus_kind(), RowFocusKind::MoveUp);

        nav.track_action("gamma", RowFocusKind::Toggle);
        assert_eq!(nav.sync_rows(&moved), Some(1));
        assert_eq!(nav.focus_kind(), RowFocusKind::Toggle);

        assert_eq!(nav.sync_rows(&["alpha".to_owned()]), Some(0));
        assert_eq!(nav.sync_rows(&[]), None);
        assert_eq!(nav.selected_index(), 0);
    }

    #[test]
    fn mod_modal_joy_command_maps_controller_layout_and_load_order_controls() {
        use ControllerGlyphs::{Nintendo, PlayStation, Xbox};
        use ModModalCommand::{ApplyAndReload, Close, MoveOrder, MoveSelection, ToggleSelected};
        for (g, b, exp) in [
            (Xbox, JoyButton::A, ToggleSelected),
            (Xbox, JoyButton::B, Close),
            (Nintendo, JoyButton::B, ToggleSelected),
            (Nintendo, JoyButton::A, Close),
            (PlayStation, JoyButton::DPAD_UP, MoveSelection(-1)),
            (PlayStation, JoyButton::DPAD_DOWN, MoveSelection(1)),
            (Xbox, JoyButton::LEFT_SHOULDER, MoveOrder(-1)),
            (Xbox, JoyButton::RIGHT_SHOULDER, MoveOrder(1)),
            (Xbox, JoyButton::DPAD_LEFT, MoveOrder(-1)),
            (Xbox, JoyButton::DPAD_RIGHT, MoveOrder(1)),
            (Xbox, JoyButton::START, ApplyAndReload),
            (Xbox, JoyButton::Y, ApplyAndReload),
        ] {
            assert_eq!(mod_modal_joy_command(g, b), Some(exp), "{g:?}:{b:?}");
        }
    }
}
