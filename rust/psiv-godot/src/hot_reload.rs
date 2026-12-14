//! Event-driven `--dev` hot-reload controller with live state preservation.
//!
//! Activates only when `--dev` is passed via Godot CLI args or `PSIV_DEV=1` is
//! set in the environment, and never during verification-neutral runs. Uses OS
//! filesystem notifications (`notify::recommended_watcher`) pushed into a
//! non-blocking channel drained once per `physics_process` tick — zero
//! background polling loops or timers.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use godot::classes::{Input, Os};
use godot::global::Key;
use godot::obj::Singleton;
use godot::prelude::*;
use kit_watch::WatchFilter;
use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, recommended_watcher};

use crate::Field;
use crate::cutscene::CutsceneLayer;
use crate::install::{self, Install, ModSourceMode, PackPaths, StartupPack};
use crate::mod_ui::ModTitleState;
use crate::pack_assets::PackAssets;
use crate::shell_hud::take_trigger_down;
use crate::shell_ui::ToastTone;

/// CLI flag enabling event-driven dev hot-reload.
pub(crate) const DEV_FLAG: &str = "--dev";

/// Environment variable (`PSIV_DEV=1`) enabling event-driven dev hot-reload.
pub(crate) const DEV_ENV: &str = "PSIV_DEV";

/// Short coalescing window for rapid editor write bursts (temp-write + rename).
pub(crate) const DEBOUNCE_WINDOW: Duration = Duration::from_millis(120);

/// Pure activation gate for `--dev` hot-reload.
///
/// Always returns `false` when `verification_neutral` is `true` so scripted
/// verification and capture runs never attach filesystem watchers or hotkeys.
pub(crate) fn is_dev_mode_enabled(
    args: &[String],
    user_args: &[String],
    env_val: Option<&OsStr>,
    verification_neutral: bool,
) -> bool {
    if verification_neutral {
        return false;
    }
    let has_flag = args
        .iter()
        .chain(user_args.iter())
        .any(|arg| arg == DEV_FLAG);
    let has_env = env_val.is_some_and(|val| val == OsStr::new("1"));
    has_flag || has_env
}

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

/// Returns the filesystem roots that `--dev` hot-reload watches for `source`.
pub(crate) fn watch_roots_for_source(source: &ModSourceMode) -> Vec<PathBuf> {
    match source {
        ModSourceMode::Directory { mods_dir } => vec![mods_dir.clone()],
        ModSourceMode::ExplicitPaths { paths } => paths.clone(),
        ModSourceMode::DisabledByEnv { .. } | ModSourceMode::IgnoredForSession { .. } => Vec::new(),
    }
}

const MOD_WATCH_FILTER: WatchFilter<'static> =
    WatchFilter::new().with_ignored_filenames(&[psiv_data::mods::MOD_PROFILE_FILE]);

/// Filters OS notifications down to real mod content mutations (create, remove,
/// data/name modify) on non-ignored paths.
fn is_relevant_mod_event(roots: &[PathBuf], event: &Event) -> bool {
    let mutating_kind = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Any
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    );
    mutating_kind && MOD_WATCH_FILTER.has_relevant_paths_under(roots, &event.paths)
}

/// Action yielded by [`DevHotReload::poll_step`] on one `physics_process` tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HotReloadAction {
    None,
    Reload { reason: &'static str },
    ToggleAutoReload { enabled: bool },
}

/// Event-driven `--dev` hot-reload state held on [`Field`].
#[derive(Default)]
pub(crate) struct DevHotReload {
    enabled: bool,
    auto_reload: bool,
    reload_count: u64,
    watched_roots: Vec<PathBuf>,
    watcher: Option<RecommendedWatcher>,
    rx: Option<mpsc::Receiver<notify::Result<Event>>>,
    pending_change_since: Option<Instant>,
    f5_key_down: bool,
    f6_key_down: bool,
}

impl DevHotReload {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            auto_reload: enabled,
            reload_count: 0,
            watched_roots: Vec::new(),
            watcher: None,
            rx: None,
            pending_change_since: None,
            f5_key_down: false,
            f6_key_down: false,
        }
    }

    pub(crate) const fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[cfg(test)]
    pub(crate) const fn is_auto_reload(&self) -> bool {
        self.auto_reload
    }

    #[cfg(test)]
    pub(crate) const fn has_pending_change(&self) -> bool {
        self.pending_change_since.is_some()
    }

    /// Reconciles the OS filesystem watcher with `roots`.
    pub(crate) fn sync_watch_roots(&mut self, roots: &[PathBuf]) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        // Register and filter with the same spelling. Removed files and
        // old rename targets may no longer exist when an event arrives.
        let mut errors = Vec::new();
        let roots: Vec<_> = roots
            .iter()
            .filter_map(|root| match root.canonicalize() {
                Ok(path) => Some(path),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    errors.push(format!("`{}`: {err}", root.display()));
                    None
                }
            })
            .collect();
        if self.watched_roots == roots && self.watcher.is_some() && errors.is_empty() {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel();
        let mut watcher = recommended_watcher(move |res| {
            let _ = tx.send(res);
        })
        .map_err(|err| format!("failed to create filesystem watcher: {err}"))?;

        self.watched_roots.clear();
        for root in roots {
            match watcher.watch(&root, RecursiveMode::Recursive) {
                Ok(()) => self.watched_roots.push(root),
                Err(err) => errors.push(format!("`{}`: {err}", root.display())),
            }
        }
        self.watcher = Some(watcher);
        self.rx = Some(rx);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("watch error(s): {}", errors.join("; ")))
        }
    }

    /// Records a relevant filesystem event at `now` for debounce coalescing.
    pub(crate) fn record_relevant_change(&mut self, now: Instant) {
        if self.enabled && self.auto_reload {
            self.pending_change_since = Some(now);
        }
    }

    fn drain_watcher_events(&mut self, now: Instant) {
        let mut saw_change = false;
        if let Some(rx) = self.rx.as_ref() {
            while let Ok(item) = rx.try_recv() {
                match item {
                    Ok(event) if is_relevant_mod_event(&self.watched_roots, &event) => {
                        saw_change = true;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        godot_warn!("hot reload watcher event error: {err}");
                    }
                }
            }
        }
        if saw_change {
            self.record_relevant_change(now);
        }
    }

    /// Advances hotkey edge detection, non-blocking event draining, and burst
    /// coalescing for one frame tick.
    pub(crate) fn poll_step(
        &mut self,
        now: Instant,
        overlay_blocking: bool,
        f5_down: bool,
        f6_down: bool,
    ) -> HotReloadAction {
        if !self.enabled {
            return HotReloadAction::None;
        }
        self.drain_watcher_events(now);

        let allow_hotkeys = !overlay_blocking;
        let f5_edge = take_trigger_down(allow_hotkeys && f5_down, &mut self.f5_key_down);
        let f6_edge = take_trigger_down(allow_hotkeys && f6_down, &mut self.f6_key_down);

        if f6_edge {
            self.auto_reload = !self.auto_reload;
            self.pending_change_since = None;
            return HotReloadAction::ToggleAutoReload {
                enabled: self.auto_reload,
            };
        }
        if f5_edge {
            self.pending_change_since = None;
            return HotReloadAction::Reload { reason: "F5" };
        }
        if !overlay_blocking
            && self.auto_reload
            && let Some(since) = self.pending_change_since
            && now.duration_since(since) >= DEBOUNCE_WINDOW
        {
            self.pending_change_since = None;
            return HotReloadAction::Reload {
                reason: "Auto-reload",
            };
        }
        HotReloadAction::None
    }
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
        match action {
            HotReloadAction::None => {}
            HotReloadAction::ToggleAutoReload { enabled } => {
                let state = if enabled { "ON" } else { "OFF" };
                godot_print!("dev hot-reload: auto-reload {state}");
                self.show_toast(
                    ToastTone::Info,
                    "Dev Auto-Reload",
                    &format!("Auto-reload {state} (F5 manual reload)"),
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
                self.hot_reload.reload_count = self.hot_reload.reload_count.saturating_add(1);
                let count = self.hot_reload.reload_count;
                let mode_note = if on_title {
                    "title rebuilt"
                } else {
                    "state preserved"
                };
                let detail = format!("{reason} #{count} ({active_count} mod(s), {mode_note})");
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
        let install = Install::current();
        let (selected, _) = install::pack_directory(&install);
        let base_pack = PackPaths::of(selected).read;
        let saved = self.settings_store.mods().clone();

        // Phase 1: Validate & build everything off to the side before mutating live state.
        let source = install::current_mod_source(&install);
        let folder = crate::mod_boot::folder_catalog(&install, &base_pack);
        let mut mod_boot = crate::mod_boot::boot(source, folder, &base_pack, &saved)
            .map_err(|failure| failure.error.to_string())?;
        let validated = mod_boot.validated.take();
        let startup =
            StartupPack::load(&mod_boot.overlay, validated).map_err(|err| err.to_string())?;
        let battle_files = match startup.battle {
            Some(files) => files,
            None => psiv_data::BattleFiles::load_overlay(&mod_boot.overlay)
                .map_err(|err| err.to_string())?,
        };
        let sound_bank = crate::audio::sound_bank_from_data(startup.data.sound())?;

        let resolved_save = crate::save_dir::session_store(&mod_boot.overlay);
        let store = resolved_save.store;
        let battle_rng = self.core_battle_rng();
        let boot_config = crate::boot::BootSessionConfig {
            store: store.as_ref(),
            mod_scenes: mod_boot.overlay.mod_scenes(),
            entry_override: mod_boot.overlay.entry_override(),
            battle_rng,
            title_autostart: crate::title_autostart(),
            scene_dialogue_autoclose: crate::scene_dialogue_autoclose(),
        };

        let on_title = self.session.as_ref().is_some_and(|s| s.title().is_some());
        let mut new_session = if on_title {
            crate::boot::configured_start(startup.data, &boot_config).power_on()?
        } else {
            let sram_bytes = self
                .session
                .as_ref()
                .ok_or_else(|| "no active session to preserve".to_owned())?
                .snapshot_sram_bytes()?;
            let restored = crate::boot::configured_start(startup.data, &boot_config)
                .from_slot_bytes(&sram_bytes, 0)
                .map_err(|err| format!("could not preserve live state: {err}"))?;
            let mut configured = crate::configure_session(restored, store.clone());
            configured.set_battle_rng(battle_rng);
            configured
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
        let ship_menu = new_session.runtime().data().ship_menu().cloned();
        let guild = new_session.runtime().data().guild().cloned();
        let credits_assets = new_session.runtime().data().ending_credits().cloned();

        self.pack_assets = PackAssets::new(mod_boot.overlay);
        self.field_plane.invalidate();
        if let Some(audio) = self.audio.as_mut() {
            audio.reload(
                sound_bank,
                self.pack_assets.clone(),
                new_session.runtime().data().sound(),
            );
        }

        if let Some(dialogue) = self.dialogue.as_mut() {
            dialogue.bind_mut().configure(&self.pack_assets, &set);
        }
        let menu_chrome = crate::camp::load_chrome(&self.pack_assets, &set).map(Rc::new);
        if let Some(shop) = self.shop.as_mut() {
            shop.bind_mut()
                .configure(&self.pack_assets, menu_chrome.clone());
            shop.bind_mut().sync(None);
        }
        if let Some(destination) = self.destination.as_mut() {
            destination
                .bind_mut()
                .configure(&self.pack_assets, menu_chrome.clone(), ship_menu);
            destination.bind_mut().sync(None, None);
        }
        if let Some(world_map) = self.world_map.as_mut() {
            world_map
                .bind_mut()
                .configure(&self.pack_assets, menu_chrome.clone());
            world_map.bind_mut().sync(None);
        }
        if let Some(job_board) = self.job_board.as_mut() {
            job_board.bind_mut().configure(menu_chrome.clone(), guild);
            job_board.bind_mut().sync(None, None);
        }
        if let Some(camp) = self.camp_menu.as_mut() {
            camp.bind_mut().configure(&self.pack_assets, menu_chrome);
            camp.bind_mut().sync(None);
        }
        if let Some(battle_screen) = self.battle_screen.as_mut() {
            battle_screen.bind_mut().hide_display();
        }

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

        if let Some(mut old_cutscene) = self.cutscene_layer.take() {
            old_cutscene.queue_free();
        }
        let mut cutscene_layer = CutsceneLayer::new_alloc();
        {
            let mut state = self.presenter.borrow_mut();
            cutscene_layer
                .bind_mut()
                .configure(&self.pack_assets, &set, state.scene_window_mut());
        }
        if let Some(assets) = credits_assets.as_ref() {
            cutscene_layer
                .bind_mut()
                .configure_credits(assets, &self.pack_assets, &set.font);
        }
        cutscene_layer
            .bind_mut()
            .set_presenter(Rc::clone(&self.presenter));
        self.base_mut().add_child(&cutscene_layer);
        self.cutscene_layer = Some(cutscene_layer);

        self.set_letterbox(reload_effects.letterbox);

        let watch_roots = watch_roots_for_source(&mod_boot.source);
        self.mod_title_state = Some(title_state);
        self.session = Some(new_session);
        let _ = self.hot_reload.sync_watch_roots(&watch_roots);

        self.sync_cram_gpu(true);
        self.sync_cutscene_layer(true, true, false, true);
        self.sync_transition();

        if on_title {
            if let Some(screen) = self.title.take() {
                screen.dispose();
            }
            self.title_build_failed = false;
            self.dispose_title_mods();
            self.build_title();
        } else {
            self.prepare_field_map();
            self.play_map_music();
            self.sync_visuals();
            self.snap_smooth_camera();
        }
        Ok((active_count, on_title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, CreateKind, DataChange, MetadataKind};
    use std::path::Path;

    #[test]
    fn dev_mode_activation_gates_on_flag_env_and_verification_neutrality() {
        let dev_arg = vec!["--dev".to_owned()];
        let other_arg = vec!["--path".to_owned(), "godot".to_owned()];

        assert!(is_dev_mode_enabled(&dev_arg, &[], None, false));
        assert!(is_dev_mode_enabled(&[], &dev_arg, None, false));
        assert!(is_dev_mode_enabled(
            &other_arg,
            &[],
            Some(OsStr::new("1")),
            false
        ));

        // Negative controls: unset / "0" / verification-neutral stay strictly off.
        assert!(!is_dev_mode_enabled(&other_arg, &[], None, false));
        assert!(!is_dev_mode_enabled(
            &other_arg,
            &[],
            Some(OsStr::new("0")),
            false
        ));
        assert!(!is_dev_mode_enabled(
            &dev_arg,
            &[],
            Some(OsStr::new("1")),
            true
        ));
    }

    #[test]
    fn ignored_editor_paths_and_event_kinds_filter_swap_temp_and_metadata_noise() {
        for ignored in [
            "mods/my-mod/.mod.json.swp",
            "mods/my-mod/enemies.json.swo",
            "mods/my-mod/enemies.json.swn",
            "mods/my-mod/enemies.json~",
            "mods/my-mod/#enemies.json#",
            "mods/my-mod/enemies.tmp",
            "mods/my-mod/sprite.part",
            "mods/my-mod/.DS_Store",
            "mods/my-mod/.git/index",
            "mods/my-mod/mod_profile.json",
        ] {
            assert!(
                MOD_WATCH_FILTER.is_ignored_path(Path::new(ignored)),
                "{ignored}"
            );
        }

        for real in [
            "mods/my-mod/mod.json",
            "mods/my-mod/patches/battle/enemies.json",
            "mods/my-mod/scenes/intro.script",
            "mods/my-mod/assets/maps/piata.png",
        ] {
            assert!(!MOD_WATCH_FILTER.is_ignored_path(Path::new(real)), "{real}");
        }

        let access = Event {
            kind: EventKind::Access(AccessKind::Any),
            paths: vec![PathBuf::from("mods/a/mod.json")],
            attrs: Default::default(),
        };
        assert!(!is_relevant_mod_event(&[], &access));

        let meta = Event {
            kind: EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
            paths: vec![PathBuf::from("mods/a/mod.json")],
            attrs: Default::default(),
        };
        assert!(!is_relevant_mod_event(&[], &meta));

        let swap_write = Event {
            kind: EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            paths: vec![PathBuf::from("mods/a/mod.json.swp")],
            attrs: Default::default(),
        };
        assert!(!is_relevant_mod_event(&[], &swap_write));

        let real_create = Event {
            kind: EventKind::Create(CreateKind::File),
            paths: vec![PathBuf::from("mods/a/scenes/hello.script")],
            attrs: Default::default(),
        };
        assert!(is_relevant_mod_event(&[], &real_create));
    }

    #[test]
    fn only_noise_inside_the_registered_pack_is_ignored() {
        let scratch = psiv_testkit::scratch_dir("dev-pack");
        let pack = scratch.join("target/mod");
        std::fs::create_dir_all(&pack).unwrap();
        let mut dev = DevHotReload::new(true);
        #[cfg(unix)]
        let requested = {
            let alias = scratch.join("alias");
            std::os::unix::fs::symlink(&pack, &alias).unwrap();
            alias
        };
        #[cfg(not(unix))]
        let requested = pack.clone();
        dev.sync_watch_roots(&[requested, scratch.join("missing")])
            .unwrap();
        let root = pack.canonicalize().unwrap();
        assert_eq!(dev.watched_roots, std::slice::from_ref(&root));
        let (tx, rx) = mpsc::channel();
        dev.rx = Some(rx);
        let now = Instant::now();
        for file in [
            "mod_profile.json",
            "target/build.json",
            "assets/.cache",
            "draft.SWO",
        ] {
            tx.send(Ok(Event::new(EventKind::Remove(
                notify::event::RemoveKind::File,
            ))
            .add_path(root.join(file))))
                .unwrap();
        }
        dev.drain_watcher_events(now);
        assert!(!dev.has_pending_change());
        // Both old and new names may be gone. A real old name still matters.
        let rename = Event::new(EventKind::Modify(ModifyKind::Name(
            notify::event::RenameMode::Both,
        )))
        .add_path(root.join("mod.json"))
        .add_path(root.join(".tmp"));
        assert!(!is_relevant_mod_event(&[], &rename));
        tx.send(Ok(rename)).unwrap();
        dev.drain_watcher_events(now);
        assert!(dev.has_pending_change());
        assert_eq!(
            dev.poll_step(now + DEBOUNCE_WINDOW, false, false, false),
            HotReloadAction::Reload {
                reason: "Auto-reload"
            }
        );
        tx.send(Ok(Event::new(EventKind::Any))).unwrap();
        dev.drain_watcher_events(now);
        assert!(dev.has_pending_change());
    }

    #[test]
    fn debounce_coalesces_bursts_and_hotkeys_transition_state_cleanly() {
        let mut dev = DevHotReload::new(true);
        assert!(dev.is_enabled());
        assert!(dev.is_auto_reload());

        let t0 = Instant::now();
        dev.record_relevant_change(t0);
        assert!(dev.has_pending_change());
        // Before debounce window elapses: still waiting.
        assert_eq!(
            dev.poll_step(t0 + Duration::from_millis(50), false, false, false),
            HotReloadAction::None
        );
        // Second event in burst slides the debounce deadline forward.
        let t1 = t0 + Duration::from_millis(80);
        dev.record_relevant_change(t1);
        assert_eq!(
            dev.poll_step(t0 + Duration::from_millis(150), false, false, false),
            HotReloadAction::None
        );
        // Once debounce window elapses after last burst event, fires once.
        assert_eq!(
            dev.poll_step(t1 + DEBOUNCE_WINDOW, false, false, false),
            HotReloadAction::Reload {
                reason: "Auto-reload"
            }
        );
        assert!(!dev.has_pending_change());

        // F6 toggles auto-reload OFF and clears pending changes; held key does not re-trigger.
        dev.record_relevant_change(t1);
        assert_eq!(
            dev.poll_step(t1, false, false, true),
            HotReloadAction::ToggleAutoReload { enabled: false }
        );
        assert!(!dev.is_auto_reload());
        assert!(!dev.has_pending_change());
        assert_eq!(dev.poll_step(t1, false, false, true), HotReloadAction::None);
        assert_eq!(
            dev.poll_step(t1, false, false, false),
            HotReloadAction::None
        );

        // Changes while auto-reload is OFF do not arm debounced reload.
        dev.record_relevant_change(t1);
        assert!(!dev.has_pending_change());

        // F5 triggers immediate manual reload even when auto-reload is OFF.
        assert_eq!(
            dev.poll_step(t1, false, true, false),
            HotReloadAction::Reload { reason: "F5" }
        );
        assert_eq!(dev.poll_step(t1, false, true, false), HotReloadAction::None);
        assert_eq!(
            dev.poll_step(t1, false, false, false),
            HotReloadAction::None
        );

        // Overlay blocking suppresses F5/F6 hotkeys cleanly.
        assert_eq!(dev.poll_step(t1, true, true, true), HotReloadAction::None);

        // F6 toggles auto-reload back ON once overlay closes.
        assert_eq!(
            dev.poll_step(t1, false, false, true),
            HotReloadAction::ToggleAutoReload { enabled: true }
        );
        assert!(dev.is_auto_reload());
    }
}
