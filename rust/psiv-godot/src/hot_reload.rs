//! Godot `--dev` hot-reload bridge delegating watch filtering and debouncing
//! to [`psiv_shell::hot_reload`].

use std::time::Instant;

use godot::classes::{Input, Os};
use godot::global::Key;
use godot::obj::Singleton;
use godot::prelude::*;
use psiv_shell::hot_reload::{
    DEV_ENV, HotReloadAction, format_auto_reload_toast_detail, format_reload_success_detail,
    is_dev_mode_enabled, watch_roots_for_source,
};
use psiv_shell::install::{self, PackPaths, StartupPack};
use psiv_shell::mod_ui::ModTitleState;

use crate::Field;
use crate::pack_assets::PackAssets;
use crate::shell_ui::ToastTone;

pub(crate) use psiv_shell::hot_reload::DevHotReload;

/// Checks Godot `OS` arguments and `PSIV_DEV` to decide whether dev hot-reload activates.
pub(crate) fn is_dev_mode_requested_from_os(verification_neutral: bool) -> bool {
    if verification_neutral {
        return false;
    }
    let os = Os::singleton();
    let collect = |arr: PackedStringArray| -> Vec<String> {
        arr.as_slice().iter().map(GString::to_string).collect()
    };
    let env_val = std::env::var_os(DEV_ENV);
    is_dev_mode_enabled(
        &collect(os.get_cmdline_args()),
        &collect(os.get_cmdline_user_args()),
        env_val.as_deref(),
        false,
    )
}

impl Field {
    /// Initializes the event-driven `--dev` hot-reload watcher after startup.
    pub(crate) fn init_dev_hot_reload(&mut self) {
        let enabled = is_dev_mode_requested_from_os(self.settings_store.is_verification_neutral());
        self.hot_reload = DevHotReload::new(enabled);
        if !enabled {
            return;
        }
        let roots = self
            .mod_title_state
            .as_ref()
            .map(|state| watch_roots_for_source(&state.source))
            .unwrap_or_default();
        if let Err(err) = self.hot_reload.sync_watch_roots(&roots) {
            godot_warn!("dev hot-reload watcher setup warning: {err}");
        }
        godot_print!(
            "dev hot-reload enabled (F5 reload, F6 auto-reload, watching {} root(s))",
            roots.len()
        );
    }

    /// Drains OS watcher events and handles `F5` / `F6` hotkeys once per physics tick.
    pub(crate) fn poll_dev_hot_reload(&mut self, overlay_blocking: bool) {
        if !self.hot_reload.is_enabled() {
            return;
        }
        let input = Input::singleton();
        let f5_down = input.is_physical_key_pressed(Key::F5);
        let f6_down = input.is_physical_key_pressed(Key::F6);
        let action = self
            .hot_reload
            .poll_step(Instant::now(), overlay_blocking, f5_down, f6_down);
        for err in self.hot_reload.take_watch_errors() {
            godot_warn!("{err}");
        }
        match action {
            HotReloadAction::None => {}
            HotReloadAction::ToggleAutoReload { enabled } => {
                let state = if enabled { "ON" } else { "OFF" };
                godot_print!("dev hot-reload: auto-reload {state}");
                self.show_toast(
                    ToastTone::Info,
                    "Dev Auto-Reload",
                    &format_auto_reload_toast_detail(enabled),
                );
            }
            HotReloadAction::Reload { reason } => {
                self.execute_hot_reload(reason);
            }
        }
    }

    /// Pre-validates mods and pack assets before mutating live state, then
    /// swaps the `Session` and rebuilds presentation preserving gameplay state.
    fn execute_hot_reload(&mut self, reason: &str) {
        if self.battle_presentation_active() {
            godot_warn!("dev hot-reload skipped during active battle");
            self.show_toast(
                ToastTone::Warning,
                "Hot Reload Skipped",
                "Finish battle and press F5 on the field to reload safely.",
            );
            return;
        }

        match self.try_hot_reload_swap() {
            Ok((active_count, on_title)) => {
                let count = self.hot_reload.record_reload_success();
                let detail = format_reload_success_detail(reason, count, active_count, on_title);
                godot_print!("dev hot-reload succeeded: {detail}");
                self.show_toast(ToastTone::Success, "Hot Reloaded", &detail);
            }
            Err(err) => {
                godot_error!("dev hot-reload failed (active game kept intact): {err}");
                self.show_toast(ToastTone::Warning, "Hot Reload Failed", &err);
            }
        }
    }

    fn try_hot_reload_swap(&mut self) -> Result<(usize, bool), String> {
        let install = crate::install::current_install();
        let (selected, _) = install::pack_directory(&install);
        let base_pack = PackPaths::of(selected).read;
        let saved = self.settings_store.mods().clone();

        // Phase 1: Validate & build everything off to the side before mutating live state.
        let source = install::current_mod_source(&install);
        let folder = psiv_shell::mod_boot::folder_catalog(&install, &base_pack);
        let mut mod_boot = psiv_shell::mod_boot::boot(source, folder, &base_pack, &saved)
            .map_err(|failure| failure.error.to_string())?;
        let validated = mod_boot.validated.take();
        let startup =
            StartupPack::load(&mod_boot.overlay, validated).map_err(|err| err.to_string())?;
        let battle_files = match startup.battle {
            Some(files) => files,
            None => psiv_data::BattleFiles::load_overlay(&mod_boot.overlay)
                .map_err(|err| err.to_string())?,
        };
        let sound_bank = psiv_sound::SoundBank::try_from(startup.data.sound())
            .map_err(|error| error.to_string())?;

        let resolved_save = crate::save_dir::session_store(&mod_boot.overlay);
        let store = resolved_save.store;
        let battle_rng = self.core_battle_rng();
        let boot_config = psiv_frame::harness::BootOptions {
            store: store.as_ref(),
            mod_scenes: Some(mod_boot.overlay.mod_scenes()),
            entry_override: mod_boot.overlay.entry_override(),
            battle_rng,
            step_frames: psiv_core::StepFrames::default(),
        }
        .session_config(crate::debug_config::selectors());

        let on_title = self.session.as_ref().is_some_and(|s| s.title().is_some());
        let mut new_session = if on_title {
            psiv_runtime::Session::start(startup.data)
                .with_config(&boot_config)
                .power_on()?
        } else {
            let sram_bytes = self
                .session
                .as_ref()
                .ok_or_else(|| "no active session to preserve".to_owned())?
                .snapshot_sram_bytes()?;
            psiv_runtime::Session::start(startup.data)
                .with_config(&boot_config)
                .from_slot_bytes(&sram_bytes, 0)
                .map_err(|err| format!("could not preserve live state: {err}"))?
        };
        new_session.set_text_speed(self.settings_store.settings().gameplay.text_speed);
        new_session
            .enable_battles(&battle_files)
            .map_err(|err| err.to_string())?;

        // Phase 2: Commit the validated swap to `Field` and rebuild presentation assets.
        let active_count = mod_boot.overlay.active_packs().len();
        let title_state = ModTitleState::from_store(
            mod_boot.source.clone(),
            &base_pack,
            &mod_boot.overlay,
            &self.settings_store,
        )
        .with_saves(
            store.as_ref().map(|s| s.directory().to_path_buf()),
            resolved_save.notice,
        );
        let set = new_session.runtime().dialogue_pack().clone();

        self.pack_assets = PackAssets::new(mod_boot.overlay);
        self.field_plane.invalidate();
        if let Some(audio) = self.audio.as_mut() {
            audio.reload(
                sound_bank,
                self.pack_assets.clone(),
                new_session.runtime().data().sound(),
            );
        }

        self.window_plane.configure(&self.pack_assets, &set);
        self.stage_plane.configure(&set, self.pack_assets.overlay());

        let stage = self.load_battle_stage(&set, &startup.command_art);
        let reload_effects = self.presenter.borrow_mut().reload_pack(
            &new_session,
            on_title,
            self.pack_assets.overlay(),
            stage,
        );
        for error in &reload_effects.errors {
            godot_error!("{error}");
        }

        self.smooth_camera
            .select_target(reload_effects.camera_target);

        let watch_roots = watch_roots_for_source(&mod_boot.source);
        self.mod_title_state = Some(title_state);
        self.session = Some(new_session);
        let _ = self.hot_reload.sync_watch_roots(&watch_roots);

        if on_title {
            self.sync_window_plane();
            self.sync_stage_plane_now();
            self.dispose_title_mods();
        } else {
            self.prepare_field_map();
            self.dispatch_host_audio(&reload_effects.audio);
            self.sync_visuals();
            self.snap_smooth_camera();
        }
        self.sync_viewport();
        Ok((active_count, on_title))
    }
}
