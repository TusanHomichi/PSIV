//! The front door's half of the field node: the session's title frames,
//! the START/CONTINUE handoff, a defeat's fade and the stage it takes down
//! for the title it restores. Split from `lib.rs` so the bridge stays below
//! the repository's one-thousand-line limit.

use godot::classes::control::{LayoutPreset, MouseFilter, SizeFlags};
use godot::classes::{CanvasLayer, HBoxContainer, Label, MarginContainer, VBoxContainer};
use godot::global::HorizontalAlignment;
use godot::prelude::*;

use psiv_frame::transitions::TransitionKind;
use psiv_runtime::{
    GameOverFrame, SaveSlotSummary, TitleEntry, TitleFrame, TitleView, TitleWindow,
};

use crate::shell_ui::{
    BORDER_GLASS, TEXT_CYAN, TEXT_GOLD, TEXT_MUTED, TEXT_WHITE, compact_card, styled_label_aligned,
};

use super::{Field, title};

/// CanvasLayer z-order for the opt-in title save-slot detail card (above HUD,
/// below Mods overlay / Pause / Options / Toasts).
const LAYER_SLOT_DETAILS: i32 = 98;

/// Formatted lines for the compact Slate-Indigo save slot detail panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlotDetailText {
    pub(crate) slot_tag: String,
    pub(crate) headline: String,
    pub(crate) subtitle: String,
}

/// Pure visibility check: only visible when the user opted in, the run is not
/// verification-neutral, and the title is showing its slot list (`Slots` or
/// `EraseSlots`).
pub(crate) fn should_show_slot_details(
    enabled: bool,
    verification_neutral: bool,
    view: &TitleView,
) -> bool {
    enabled && !verification_neutral && view.window == TitleWindow::Slots
}

/// Turns a packed map symbol such as `MapID_PiataAcademy_F1` into a readable
/// location label (`Piata Academy F1`).
pub(crate) fn format_map_location(symbol: &str) -> String {
    let stripped = symbol.strip_prefix("MapID_").unwrap_or(symbol);
    let mut out = String::with_capacity(stripped.len() + 4);
    let mut prev: Option<char> = None;
    for ch in stripped.chars() {
        if ch == '_' {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            prev = Some(' ');
            continue;
        }
        if let Some(p) = prev
            && p.is_ascii_lowercase()
            && ch.is_ascii_uppercase()
            && !out.ends_with(' ')
        {
            out.push(' ');
        }
        out.push(ch);
        prev = Some(ch);
    }
    out.trim().to_owned()
}

/// Formats one slot's summary card lines for the cursor row (`0..3`).
pub(crate) fn format_slot_detail(slot: usize, summary: Option<&SaveSlotSummary>) -> SlotDetailText {
    let slot_tag = format!("SLOT {}", slot + 1);
    match summary {
        Some(info) if info.occupied => {
            let level = if info.leader_level > 0 {
                format!("Lv.{}", info.leader_level)
            } else {
                "Lv.--".to_owned()
            };
            let location = format_map_location(&info.map_symbol);
            SlotDetailText {
                slot_tag,
                headline: format!("{}   {level}", info.leader_name),
                subtitle: format!("{location}  ·  {} Meseta", info.meseta),
            }
        }
        _ => SlotDetailText {
            slot_tag,
            headline: "Empty Slot".to_owned(),
            subtitle: "No saved data".to_owned(),
        },
    }
}

/// Compact Slate-Indigo Glass detail card mounted lazily under `Field` while
/// browsing title save slots with `show_save_slot_details` enabled.
pub(crate) struct TitleSlotDetailPanel {
    layer: Gd<CanvasLayer>,
    slot_label: Gd<Label>,
    headline_label: Gd<Label>,
    subtitle_label: Gd<Label>,
    last_text: Option<SlotDetailText>,
}

impl TitleSlotDetailPanel {
    fn create(parent: &mut Gd<godot::classes::Node2D>) -> Self {
        let mut layer = CanvasLayer::new_alloc();
        layer.set_layer(LAYER_SLOT_DETAILS);

        let mut margin = MarginContainer::new_alloc();
        margin.set_anchors_preset(LayoutPreset::BOTTOM_WIDE);
        margin.set_mouse_filter(MouseFilter::IGNORE);
        for (side, val) in [
            ("margin_left", 16),
            ("margin_right", 16),
            ("margin_bottom", 18),
            ("margin_top", 0),
        ] {
            margin.add_theme_constant_override(side, val);
        }

        let mut row = HBoxContainer::new_alloc();
        row.set_alignment(godot::classes::box_container::AlignmentMode::CENTER);
        row.set_mouse_filter(MouseFilter::IGNORE);

        let mut content = VBoxContainer::new_alloc();
        content.add_theme_constant_override("separation", 3);
        content.set_mouse_filter(MouseFilter::IGNORE);

        let mut top_row = HBoxContainer::new_alloc();
        top_row.add_theme_constant_override("separation", 12);
        top_row.set_mouse_filter(MouseFilter::IGNORE);

        let slot_label = styled_label_aligned("", 14, TEXT_GOLD, false, HorizontalAlignment::LEFT);
        let headline_label =
            styled_label_aligned("", 15, TEXT_WHITE, false, HorizontalAlignment::LEFT);
        top_row.add_child(&slot_label);
        top_row.add_child(&headline_label);

        let subtitle_label =
            styled_label_aligned("", 13, TEXT_CYAN, false, HorizontalAlignment::LEFT);

        content.add_child(&top_row);
        content.add_child(&subtitle_label);

        let mut card = compact_card(&content, 16.0, 9.0, BORDER_GLASS);
        card.set_h_size_flags(SizeFlags::SHRINK_CENTER);
        card.set_mouse_filter(MouseFilter::IGNORE);
        row.add_child(&card);
        margin.add_child(&row);
        layer.add_child(&margin);
        parent.add_child(&layer);

        Self {
            layer,
            slot_label,
            headline_label,
            subtitle_label,
            last_text: None,
        }
    }

    fn show(&mut self, text: SlotDetailText, occupied: bool) {
        self.layer.set_visible(true);
        if self.last_text.as_ref() == Some(&text) {
            return;
        }
        self.slot_label.set_text(&text.slot_tag);
        self.headline_label.set_text(&text.headline);
        self.headline_label
            .add_theme_color_override("font_color", if occupied { TEXT_WHITE } else { TEXT_MUTED });
        self.subtitle_label.set_text(&text.subtitle);
        self.subtitle_label
            .add_theme_color_override("font_color", if occupied { TEXT_CYAN } else { TEXT_MUTED });
        self.last_text = Some(text);
    }

    fn hide(&mut self) {
        self.layer.set_visible(false);
    }

    fn dispose(mut self) {
        self.layer.set_visible(false);
        self.layer.queue_free();
    }
}

impl Field {
    /// One frame of the front door: the session's title mode, presented.
    ///
    /// The session owns the phases, the rows and the slot rules; this rebuilds
    /// the nodes when the title appears (a power-on or a defeat) and applies
    /// what came back: the view, the erase's log line, the failure's, and the
    /// handoff when START or CONTINUE entered the game.
    pub(crate) fn drive_title_frame(&mut self) {
        if self.title_mods_modal_open() {
            return;
        }
        let pad = self.frame_pad();
        let Some(frame) = self.session_frame(pad, false) else {
            return;
        };
        let Some(title) = frame.title else {
            return;
        };
        self.present_title(title);
    }

    /// Presents one title frame.
    pub(crate) fn present_title(&mut self, frame: TitleFrame) {
        if self.title.is_none() && !self.title_build_failed {
            self.build_title();
        }
        if let Some(sound_id) = frame.sound_request
            && let Some(audio) = self.audio.as_mut()
        {
            audio.start();
            audio.play(sound_id);
        }
        if let Some(view) = frame.view {
            let camera = self.camera.as_ref().map(|node| node.get_position());
            if let Some(screen) = self.title.as_mut() {
                if let Some(center) = camera {
                    screen.reposition(center);
                }
                screen.present(&view);
            }
            self.sync_title_mods(&view);
            self.sync_title_slot_details(&view);
            let ticks = view.ticks;
            let anim_tick = self.animation.tick();
            title::title_debug_shot(self, anim_tick, ticks);
        }
        if let Some(erased) = frame.erased {
            match erased {
                psiv_runtime::TitleErase::Erased { slot, path } => {
                    godot_print!("title: erased save slot {} ({path})", slot + 1);
                }
                psiv_runtime::TitleErase::Failed { slot, error } => {
                    godot_error!("title: ERASE DATA slot {} failed: {error}", slot + 1);
                }
            }
        }
        if let Some(failure) = frame.failure {
            match failure {
                psiv_runtime::TitleFailure::NewGame(error) => {
                    godot_error!("title: new game failed to build: {error}");
                }
                psiv_runtime::TitleFailure::Continue { slot, error } => {
                    godot_error!(
                        "title: CONTINUE slot {} failed validation: {error}",
                        slot + 1
                    );
                }
            }
        }
        if let Some(entry) = frame.entered {
            self.finish_title_entry(entry);
        }
    }

    /// Builds the front door's nodes from the session's pack. A pack that
    /// lacks the title's art is reported once and never rebuilt: the session
    /// still runs the title's frames, with nothing drawn for them.
    pub(crate) fn build_title(&mut self) {
        let Some((set, title_cycle)) = self.session.as_ref().map(|s| {
            (
                s.runtime().dialogue_pack().clone(),
                s.runtime().data().title_palette_cycle().cloned(),
            )
        }) else {
            return;
        };
        let assets = self.pack_assets.clone();
        self.title =
            title::TitleScreen::build(&assets, &set, title_cycle.as_ref(), self.base_mut());
        self.title_build_failed = self.title.is_none();
    }

    /// START or CONTINUE entered the game: the session already built the
    /// runtime and armed the battle pack, so this only takes the front door
    /// down and shows the field, in the order the shell's own title driver had.
    pub(crate) fn finish_title_entry(&mut self, entry: TitleEntry) {
        // The START/CONTINUE frame belongs to the front door. The next actual
        // Session::frame call is gameplay byte 1, not a shell callback guess.
        self.tape_frames = 0;
        self.tape_last_pad = None;
        self.tape_save_writes = [0; 3];
        if let Some(session) = self.session.as_ref() {
            self.animation.enter_field(session);
        }
        match entry {
            TitleEntry::Started { event_started } => {
                self.load_map_visuals();
                self.sync_visuals();
                if event_started {
                    godot_print!("title: START — new game, firing Event_GameStart");
                    self.presentation.visuals.reload_field_objects();
                    self.presentation.reset_scene();
                    self.set_letterbox(true);
                } else {
                    let direct_entry = self.pack_assets.overlay().entry_override().is_some()
                        || self
                            .session
                            .as_ref()
                            .and_then(|s| s.runtime().data().new_game())
                            .is_some_and(|ng| ng.event_index == 0);
                    if direct_entry {
                        godot_print!("title: START — entering field directly");
                        self.play_map_music();
                    } else {
                        godot_error!("title: Event_GameStart did not start");
                    }
                }
            }
            TitleEntry::Continued { slot } => {
                godot_print!("title: CONTINUE loaded slot {}", slot + 1);
                self.load_map_visuals();
                self.play_map_music();
                self.sync_visuals();
            }
        }
        self.start_transition(TransitionKind::GameStart);
        // A later game over builds a new title. Release the old nodes instead
        // of accumulating hidden copies.
        if let Some(screen) = self.title.take() {
            screen.dispose();
        }
        self.dispose_title_slot_details();
        self.dispose_title_mods();
    }

    /// Shows or hides the opt-in compact Slate-Indigo save slot detail panel.
    fn sync_title_slot_details(&mut self, view: &TitleView) {
        let enabled = self
            .settings_store
            .settings()
            .gameplay
            .show_save_slot_details;
        let neutral = self.settings_store.is_verification_neutral();
        if !should_show_slot_details(enabled, neutral, view) {
            if let Some(panel) = self.title_slot_details.as_mut() {
                panel.hide();
            }
            return;
        }
        let summary = self
            .session
            .as_ref()
            .and_then(|session| session.title_slot_summaries().get(view.cursor).cloned())
            .flatten();
        let occupied = summary.as_ref().is_some_and(|s| s.occupied);
        let text = format_slot_detail(view.cursor, summary.as_ref());
        if self.title_slot_details.is_none() {
            let mut base = self.base_mut();
            let panel = TitleSlotDetailPanel::create(&mut base);
            drop(base);
            self.title_slot_details = Some(panel);
        }
        if let Some(panel) = self.title_slot_details.as_mut() {
            panel.show(text, occupied);
        }
    }

    /// Frees the opt-in title save-slot detail panel when leaving the title or
    /// tearing down the scene tree.
    pub(crate) fn dispose_title_slot_details(&mut self) {
        if let Some(panel) = self.title_slot_details.take() {
            panel.dispose();
        }
    }

    /// Presents the defeat fade and, on its last frame, the title it restores.
    pub(crate) fn present_game_over(&mut self, game_over: Option<GameOverFrame>) {
        let Some(fade) = game_over else {
            return;
        };
        if fade.frames == 0 {
            self.start_transition(TransitionKind::SceneFadeOut);
            return;
        }
        if !fade.title_restored {
            return;
        }
        self.take_down_stage_for_title();
        self.play_sound(0xFB);
        godot_print!("game over: title restored; saved slots unchanged");
    }

    /// Takes the battle stage, the menus, the scene presentation, the cover
    /// and the letterbox down for a title the session has restored over the
    /// field. The title's frames present none of them, so whatever is left up
    /// here stays over the title until the game is entered again.
    pub(crate) fn take_down_stage_for_title(&mut self) {
        if let Some(screen) = self.battle_screen.as_mut() {
            screen.hide();
            screen.bind_mut().release_stage();
        }
        self.battle_field_visibility = None;
        self.presentation.visuals.reload_field_objects();
        self.presentation.reset_scene();
        if let Some(board) = self.job_board.as_mut() {
            board.bind_mut().sync(None, None);
        }
        if let Some(shop) = self.shop.as_mut() {
            shop.bind_mut().sync(None);
        }
        if let Some(camp) = self.camp_menu.as_mut() {
            camp.bind_mut().sync(None);
        }
        if let Some(screen) = self.destination.as_mut() {
            screen.bind_mut().sync(None, None, None);
        }
        if let Some(screen) = self.world_map.as_mut() {
            screen.bind_mut().sync(None);
        }
        self.sync_dialogue_view();
        if let Some(layer) = self.cutscene_layer.as_mut() {
            let mut layer = layer.bind_mut();
            layer.end_opening();
            layer.clear_planes();
            layer.sync_credits(None);
            layer.sync_flight_caption(None);
            layer.clear_red_flash();
            layer.window_destroy();
        }
        self.transition = None;
        self.sync_transition();
        self.set_letterbox(false);
        self.dispose_title_slot_details();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_runtime::TitlePhase;

    fn view(phase: TitlePhase, window: TitleWindow, cursor: usize) -> TitleView {
        TitleView {
            phase,
            window,
            cursor,
            slots: [true, false, false],
            ticks: 0,
            elapsed: 0,
        }
    }

    #[test]
    fn slot_details_visibility_gates_on_opt_in_neutrality_and_slot_window() {
        let slots_view = view(TitlePhase::Slots, TitleWindow::Slots, 0);
        let erase_view = view(TitlePhase::EraseSlots, TitleWindow::Slots, 1);
        let menu_view = view(TitlePhase::Menu, TitleWindow::SaveOptions, 0);

        assert!(should_show_slot_details(true, false, &slots_view));
        assert!(should_show_slot_details(true, false, &erase_view));
        assert!(!should_show_slot_details(false, false, &slots_view));
        assert!(!should_show_slot_details(true, true, &slots_view));
        assert!(!should_show_slot_details(true, false, &menu_view));
    }

    #[test]
    fn format_slot_detail_formats_occupied_and_empty_slots_cleanly() {
        assert_eq!(
            format_map_location("MapID_PiataAcademy_F1"),
            "Piata Academy F1"
        );
        assert_eq!(format_map_location("0x010"), "0x010");

        let summary = SaveSlotSummary {
            occupied: true,
            leader_char: Some(0),
            leader_name: "Chaz".to_owned(),
            leader_level: 7,
            map_id: 0x010,
            map_symbol: "MapID_PiataAcademy_F1".to_owned(),
            meseta: 425,
            modified_secs: Some(1_700_000_000),
        };
        let occupied = format_slot_detail(0, Some(&summary));
        assert_eq!(occupied.slot_tag, "SLOT 1");
        assert_eq!(occupied.headline, "Chaz   Lv.7");
        assert_eq!(occupied.subtitle, "Piata Academy F1  ·  425 Meseta");

        let empty = format_slot_detail(2, None);
        assert_eq!(empty.slot_tag, "SLOT 3");
        assert_eq!(empty.headline, "Empty Slot");
        assert_eq!(empty.subtitle, "No saved data");
    }
}
