//! Engine-free event-driven `--dev` hot-reload controller, `kit-watch`
//! filtering, and burst debouncing shared across Godot and Bevy hosts.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

pub use kit_watch::WatchFilter;
use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, recommended_watcher};

use crate::install::ModSourceMode;
use crate::shell_hud::take_trigger_down;

/// CLI flag enabling event-driven dev hot-reload.
pub const DEV_FLAG: &str = "--dev";

/// Environment variable (`PSIV_DEV=1`) enabling event-driven dev hot-reload.
pub const DEV_ENV: &str = "PSIV_DEV";

/// Short coalescing window for rapid editor write bursts (temp-write + rename).
pub const DEBOUNCE_WINDOW: Duration = Duration::from_millis(120);

/// Pure activation gate for `--dev` hot-reload.
///
/// Always returns `false` when `verification_neutral` is `true` so scripted
/// verification and capture runs never attach filesystem watchers or hotkeys.
#[must_use]
pub fn is_dev_mode_enabled(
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

/// Returns the filesystem roots that `--dev` hot-reload watches for `source`.
#[must_use]
pub fn watch_roots_for_source(source: &ModSourceMode) -> Vec<PathBuf> {
    match source {
        ModSourceMode::Directory { mods_dir } => vec![mods_dir.clone()],
        ModSourceMode::ExplicitPaths { paths } => paths.clone(),
        ModSourceMode::Unconfigured
        | ModSourceMode::DisabledByEnv { .. }
        | ModSourceMode::IgnoredForSession { .. } => Vec::new(),
    }
}

pub const MOD_WATCH_FILTER: WatchFilter<'static> =
    WatchFilter::new().with_ignored_filenames(&[psiv_data::mods::MOD_PROFILE_FILE]);

/// Filters OS notifications down to real mod content mutations (create, remove,
/// data/name modify) on non-ignored paths.
#[must_use]
pub fn is_relevant_mod_event(roots: &[PathBuf], event: &Event) -> bool {
    let mutating_kind = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Any
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    );
    mutating_kind && MOD_WATCH_FILTER.has_relevant_paths_under(roots, &event.paths)
}

/// Action yielded by [`DevHotReload::poll_step`] on one frame/physics tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotReloadAction {
    None,
    Reload { reason: &'static str },
    ToggleAutoReload { enabled: bool },
}

/// Formats the success detail shown in logs and the `"Hot Reloaded"` toast.
#[must_use]
pub fn format_reload_success_detail(
    reason: &str,
    count: u64,
    active_count: usize,
    on_title: bool,
) -> String {
    let mode_note = if on_title {
        "title rebuilt"
    } else {
        "state preserved"
    };
    format!("{reason} #{count} ({active_count} mod(s), {mode_note})")
}

/// Formats the body detail shown in the `"Dev Auto-Reload"` toggle toast.
#[must_use]
pub fn format_auto_reload_toast_detail(enabled: bool) -> String {
    let state = if enabled { "ON" } else { "OFF" };
    format!("Auto-reload {state} (F5 manual reload)")
}

/// Event-driven `--dev` hot-reload state shared by desktop hosts.
#[derive(Default)]
pub struct DevHotReload {
    enabled: bool,
    auto_reload: bool,
    reload_count: u64,
    watched_roots: Vec<PathBuf>,
    watcher: Option<RecommendedWatcher>,
    rx: Option<Mutex<mpsc::Receiver<notify::Result<Event>>>>,
    pending_change_since: Option<Instant>,
    f5_key_down: bool,
    f6_key_down: bool,
    pending_errors: Vec<String>,
}

impl DevHotReload {
    #[must_use]
    pub fn new(enabled: bool) -> Self {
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
            pending_errors: Vec::new(),
        }
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub const fn is_auto_reload(&self) -> bool {
        self.auto_reload
    }

    #[must_use]
    pub const fn reload_count(&self) -> u64 {
        self.reload_count
    }

    /// Increments and returns the committed reload count after a successful swap.
    pub fn record_reload_success(&mut self) -> u64 {
        self.reload_count = self.reload_count.saturating_add(1);
        self.reload_count
    }

    #[must_use]
    pub const fn has_pending_change(&self) -> bool {
        self.pending_change_since.is_some()
    }

    #[must_use]
    pub fn watched_roots(&self) -> &[PathBuf] {
        &self.watched_roots
    }

    /// Drains any non-fatal watcher errors recorded during [`Self::drain_watcher_events`].
    pub fn take_watch_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_errors)
    }

    /// Reconciles the OS filesystem watcher with `roots`.
    ///
    /// # Errors
    ///
    /// Returns an error if creating the watcher fails or any root fails to register.
    pub fn sync_watch_roots(&mut self, roots: &[PathBuf]) -> Result<(), String> {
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
        self.rx = Some(Mutex::new(rx));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("watch error(s): {}", errors.join("; ")))
        }
    }

    /// Records a relevant filesystem event at `now` for debounce coalescing.
    pub fn record_relevant_change(&mut self, now: Instant) {
        if self.enabled && self.auto_reload {
            self.pending_change_since = Some(now);
        }
    }

    /// Non-blockingly drains queued OS watcher events at `now`.
    pub fn drain_watcher_events(&mut self, now: Instant) {
        let mut saw_change = false;
        if let Some(rx_lock) = self.rx.as_ref()
            && let Ok(rx) = rx_lock.lock()
        {
            while let Ok(item) = rx.try_recv() {
                match item {
                    Ok(event) if is_relevant_mod_event(&self.watched_roots, &event) => {
                        saw_change = true;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        self.pending_errors
                            .push(format!("hot reload watcher event error: {err}"));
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
    pub fn poll_step(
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
        dev.rx = Some(Mutex::new(rx));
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
