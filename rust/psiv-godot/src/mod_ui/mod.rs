//! Godot in-game mod UI: startup error screen and title-screen Mods overlay (#785).
//!
//! Pure view models, visibility rules, formatting, and manager state live in
//! [`psiv_shell::mod_ui`]; Godot `CanvasLayer` presentation lives in
//! [`error_screen`] and [`title_overlay`], reusing the modern glass shell
//! chrome in [`crate::shell_ui`].

mod error_screen;
mod title_overlay;
mod title_overlay_layout;

use std::path::Path;

use godot::prelude::*;
use psiv_data::mods::{ModCatalog, ModError};
use psiv_runtime::{TitlePhase, TitleView};
use psiv_shell::install::{ModSourceMode, set_session_ignore_mods};
use psiv_shell::mod_boot::ModBoot;
use psiv_shell::mod_ui::ModErrorView;
use psiv_shell::mod_ui::manager_state::ModsRequest;

use crate::Field;
use crate::shell_ui::ToastTone;

pub(crate) use error_screen::ModErrorScreen;
pub(crate) use title_overlay::TitleModsOverlay;

impl Field {
    fn mod_ui_scale_pct(&self) -> u8 {
        if self.settings_store.is_verification_neutral() {
            100
        } else {
            self.settings_store.settings().graphics.ui_scale_pct
        }
    }

    /// Boots `source`'s mods over `base_pack`, or mounts [`ModErrorScreen`]
    /// on failure so a broken mod never leaves a blank screen.
    pub(crate) fn apply_mods_or_show_error(
        &mut self,
        source: ModSourceMode,
        folder: Result<ModCatalog, ModError>,
        base_pack: &Path,
    ) -> Option<ModBoot> {
        let saved = self.settings_store.mods().clone();
        match psiv_shell::mod_boot::boot(source, folder, base_pack, &saved) {
            Ok(boot) => {
                for skipped in &boot.skipped {
                    godot_warn!("mod skipped: {skipped}");
                }
                for m in boot.overlay.active_packs() {
                    godot_print!("loaded mod: {} ({} v{})", m.name, m.id, m.version);
                }
                self.pack_assets = crate::pack_assets::PackAssets::new(boot.overlay.clone());
                Some(boot)
            }
            Err(failure) => {
                godot_error!("mod load failed: {}", failure.error);
                let view = ModErrorView::from_failure(&failure, self.settings_store.can_save());
                let screen = ModErrorScreen::create(view, self.mod_ui_scale_pct());
                self.base_mut().add_child(&screen);
                self.mod_error_screen = Some(screen);
                None
            }
        }
    }

    /// Ensures the title mod HUD overlay exists when modded or noticed, and
    /// syncs it with the current [`TitleView`]. Never allocates nodes on vanilla runs.
    pub(crate) fn sync_title_mods(&mut self, view: &TitleView) {
        let Some(state) = self.mod_title_state.as_ref() else {
            return;
        };
        if !state.needs_title_overlay() {
            return;
        }
        if self.title_mods.is_none() {
            let ui_scale_pct = self.mod_ui_scale_pct();
            let mut overlay = TitleModsOverlay::create(state.clone());
            overlay.bind_mut().set_ui_scale_pct(ui_scale_pct);
            self.base_mut().add_child(&overlay);
            self.title_mods = Some(overlay);
        }
        if let Some(overlay) = self.title_mods.as_mut() {
            overlay.bind_mut().sync_phase(view.phase);
        }
    }

    /// Opens the interactive Mods manager modal on demand (e.g. from the Pause drawer),
    /// allocating `TitleModsOverlay` lazily on vanilla runs so startup parity stays untouched.
    pub(crate) fn open_mods_manager(&mut self) {
        if self.title_mods.is_none() {
            let Some(state) = self.mod_title_state.as_ref() else {
                self.show_toast(
                    crate::shell_ui::ToastTone::Info,
                    "Mods Unavailable",
                    "No mod directory is configured for this session.",
                );
                return;
            };
            let ui_scale_pct = self.mod_ui_scale_pct();
            let mut overlay = TitleModsOverlay::create(state.clone());
            overlay.bind_mut().set_ui_scale_pct(ui_scale_pct);
            overlay.bind_mut().sync_phase(TitlePhase::Sega);
            self.base_mut().add_child(&overlay);
            self.title_mods = Some(overlay);
        }
        if let Some(overlay) = self.title_mods.as_mut() {
            overlay.bind_mut().open_modal();
        }
    }

    /// Whether the in-game Mods modal panel currently owns keyboard/pad input.
    pub(crate) fn title_mods_modal_open(&self) -> bool {
        self.title_mods
            .as_ref()
            .is_some_and(|overlay| overlay.bind().is_modal_open())
    }

    /// Forwards what the Mods screen and the mod error screen queued: a
    /// toast, or entries to save before reloading with mods on.
    pub(crate) fn drain_mod_requests(&mut self) {
        let (toast, request) = self.title_mods.as_mut().map_or((None, None), |overlay| {
            let mut overlay = overlay.bind_mut();
            (overlay.take_pending_toast(), overlay.take_request())
        });
        if let Some((tone, title, detail)) = toast {
            self.show_toast(tone, &title, &detail);
        }
        if let Some(request) = request {
            if let Err(error) = self.apply_mods_request(request) {
                godot_error!("title mods: {error}");
                self.show_toast(ToastTone::Warning, "Mods Not Saved", &error);
            }
            return;
        }
        let pending = self
            .mod_error_screen
            .as_mut()
            .and_then(|screen| screen.bind_mut().take_request());
        if let Some(entries) = pending
            && let Err(error) = self.apply_mods_request(ModsRequest::Save(entries))
            && let Some(screen) = self.mod_error_screen.as_mut()
        {
            screen
                .bind_mut()
                .show_status(&format!("Could not update settings.json: {error}"));
        }
    }

    /// Saves `request`'s entries (if any) and reloads with mods on.
    fn apply_mods_request(&mut self, request: ModsRequest) -> Result<(), String> {
        if let ModsRequest::Save(entries) = request {
            self.settings_store.replace_mods(entries)?;
        }
        godot_print!("mods: applying the saved list; reloading");
        set_session_ignore_mods(false);
        self.base_mut().get_tree().reload_current_scene();
        Ok(())
    }

    /// Tears down the title mod overlay when leaving the title for gameplay.
    pub(crate) fn dispose_title_mods(&mut self) {
        if let Some(mut overlay) = self.title_mods.take() {
            overlay.queue_free();
        }
    }
}
