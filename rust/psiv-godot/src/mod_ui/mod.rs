//! In-game mod UI: startup error screen, title-screen active mods indicator,
//! lightweight Mods manager panel, and save-profile mismatch notices (#785).
//!
//! Pure state, visibility rules, formatting, and persistence helpers live here
//! so they are directly covered by Rust unit tests without requiring Godot.
//! Godot `CanvasLayer` presentation lives in [`error_screen`] and
//! [`title_overlay`], reusing the modern glass shell chrome in
//! [`crate::shell_ui`].

mod error_screen;
pub(crate) mod manager_state;
#[cfg(test)]
mod tests;
mod title_overlay;
mod title_overlay_layout;

use std::path::{Path, PathBuf};

use godot::prelude::*;
use kit_pack::{PackId, PackKind};
use psiv_data::mods::{ActivePack, ModCatalog, ModError};
use psiv_data::{ModSettings, PackOverlay};
use psiv_runtime::{TitlePhase, TitleView};

use crate::Field;
use crate::install::{ModSourceMode, set_session_ignore_mods};
use crate::mod_boot::{ModBoot, ModBootFailure};
use crate::mod_ui::manager_state::ModsRequest;
use crate::save_dir::SaveProfileNotice;
use crate::shell_ui::ToastTone;

pub(crate) use error_screen::ModErrorScreen;
pub(crate) use title_overlay::TitleModsOverlay;

/// Maximum active mod names listed inline on the title-screen corner badge
/// before summarizing the rest as `(+N more)`.
const MAX_INLINE_ACTIVE_MODS: usize = 3;

/// Pure view model for the on-screen mod load error screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModErrorView {
    pub(crate) headline: String,
    pub(crate) subtitle: String,
    pub(crate) mod_label: String,
    pub(crate) file_label: String,
    pub(crate) detail: String,
    /// The button that switches the named mod off, and the entries it saves.
    pub(crate) disable: Option<(String, ModSettings)>,
    /// The resolver's order, when the order alone is the problem.
    pub(crate) suggestion: Option<ModSettings>,
    pub(crate) recovery_hint: String,
}

impl ModErrorView {
    /// The error screen for `failure`; the fixes that save entries are
    /// offered only when `settings.json` may be written.
    pub(crate) fn from_failure(failure: &ModBootFailure, settings_writable: bool) -> Self {
        let error = &failure.error;
        let disable = failure
            .disable
            .as_ref()
            .filter(|_| settings_writable)
            .map(|(id, entries)| (format!("Disable `{id}` & Retry"), entries.clone()));
        let suggestion = failure.suggestion.clone().filter(|_| settings_writable);
        let recovery_hint = match &failure.source {
            ModSourceMode::Directory { mods_dir } => format!(
                "Fix or remove this mod under {}, switch it off on the Mods screen, \
                 or launch unmodified with PSIV_MODS=none.",
                mods_dir.display()
            ),
            ModSourceMode::ExplicitPaths { .. } => {
                "Mods were loaded via PSIV_MODS. Fix the listed file, unset PSIV_MODS, \
                 or launch with PSIV_MODS=none (or choose Launch Unmodified below)."
                    .to_owned()
            }
            ModSourceMode::DisabledByEnv { .. } | ModSourceMode::IgnoredForSession { .. } => {
                "Launch unmodified below or retry after fixing your mods folder.".to_owned()
            }
        };
        Self {
            headline: "Mod failed to load".to_owned(),
            subtitle: "MOD LOADER  ·  STARTUP ERROR".to_owned(),
            mod_label: error.mod_id.clone(),
            file_label: error.file.clone(),
            detail: error.detail.clone(),
            disable,
            suggestion,
            recovery_hint,
        }
    }
}

/// Which title-screen HUD elements should be visible on a given title frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct TitleHudVisibility {
    pub(crate) show_active_mods_banner: bool,
    pub(crate) show_mods_button: bool,
    pub(crate) show_save_notice: bool,
}

/// Whether `phase` is an interactive title phase where mod HUD elements may
/// appear (never over the Sega logo, initial reveal animation, or Sound Test).
pub(crate) fn is_interactive_title_phase(phase: TitlePhase) -> bool {
    matches!(
        phase,
        TitlePhase::PressStart
            | TitlePhase::Menu
            | TitlePhase::Slots
            | TitlePhase::EraseSlots
            | TitlePhase::EraseConfirm
    )
}

/// Pure visibility rules for the title-screen mod indicator, Mods button, and
/// save-profile mismatch notice.
///
/// Guarantees 100% vanilla parity: when no mods are active, no mods exist in
/// `mods/` (or `PSIV_MODS=none` is set), and there is no save-profile mismatch
/// notice, every flag is `false`.
pub(crate) fn title_hud_visibility(
    phase: TitlePhase,
    active_mods: &[ActivePack],
    discovered_count: usize,
    source: &ModSourceMode,
    save_notice: Option<&SaveProfileNotice>,
    notice_dismissed: bool,
) -> TitleHudVisibility {
    if !is_interactive_title_phase(phase) {
        return TitleHudVisibility::default();
    }
    let show_save_notice = save_notice.is_some() && !notice_dismissed;
    if matches!(source, ModSourceMode::DisabledByEnv { .. }) {
        return TitleHudVisibility {
            show_active_mods_banner: false,
            show_mods_button: false,
            show_save_notice,
        };
    }
    let show_active_mods_banner = !active_mods.is_empty();
    let show_mods_button = !active_mods.is_empty()
        || discovered_count > 0
        || matches!(source, ModSourceMode::IgnoredForSession { .. });
    TitleHudVisibility {
        show_active_mods_banner,
        show_mods_button,
        show_save_notice,
    }
}

/// Concise title-screen active-mod indicator text in load order.
/// Returns `None` on vanilla runs (`active_mods.is_empty()`).
pub(crate) fn format_active_mods_banner(active_mods: &[ActivePack]) -> Option<String> {
    if active_mods.is_empty() {
        return None;
    }
    let listed: Vec<String> = active_mods
        .iter()
        .take(MAX_INLINE_ACTIVE_MODS)
        .map(|m| format!("{} v{}", m.name, m.version))
        .collect();
    let overflow = active_mods.len().saturating_sub(MAX_INLINE_ACTIVE_MODS);
    let summary = if overflow > 0 {
        format!("{} (+{overflow} more)", listed.join(", "))
    } else {
        listed.join(", ")
    };
    let count = active_mods.len();
    let noun = if count == 1 { "MOD" } else { "MODS" };
    Some(format!("{count} {noun} ACTIVE: {summary}"))
}

/// Compact label for the title-screen Mods manager button.
pub(crate) fn format_mods_button_label(
    active_mods: &[ActivePack],
    discovered_count: usize,
    source: &ModSourceMode,
) -> String {
    match source {
        ModSourceMode::IgnoredForSession { .. } => "Mods (bypassed) [M]".to_owned(),
        _ if !active_mods.is_empty() => format!("Mods ({}) [M]", active_mods.len()),
        _ if discovered_count > 0 => format!("Mods (0/{discovered_count}) [M]"),
        _ => "Mods [M]".to_owned(),
    }
}

/// Formatted in-game notice for a `mod_profile.json` mismatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SaveNoticeView {
    pub(crate) title: String,
    pub(crate) details: Vec<String>,
}

/// Formats a [`SaveProfileNotice`] for the in-game title/continue banner.
/// Returns `None` for an empty diff (negative control).
pub(crate) fn format_save_profile_notice(notice: &SaveProfileNotice) -> Option<SaveNoticeView> {
    match notice {
        SaveProfileNotice::Diff(diff) => {
            if diff.is_empty() {
                return None;
            }
            let mut details = Vec::new();
            if !diff.added.is_empty() {
                details.push(format!("Added: {}", diff.added.join(", ")));
            }
            if !diff.removed.is_empty() {
                details.push(format!("Removed: {}", diff.removed.join(", ")));
            }
            if diff.order_changed {
                details.push("Load order changed".to_owned());
            }
            if !diff.version_changes.is_empty() {
                let versions: Vec<String> = diff
                    .version_changes
                    .iter()
                    .map(|(id, prev, curr)| format!("{id} ({prev} -> {curr})"))
                    .collect();
                details.push(format!("Updated: {}", versions.join(", ")));
            }
            Some(SaveNoticeView {
                title: "Save profile differs from active mods".to_owned(),
                details,
            })
        }
        SaveProfileNotice::Unreadable(error) => Some(SaveNoticeView {
            title: "Save mod profile could not be read".to_owned(),
            details: vec![error.clone()],
        }),
        SaveProfileNotice::Moved(legacy) => Some(SaveNoticeView {
            title: "Saves for these mods are in a new folder".to_owned(),
            details: vec![format!(
                "An older release kept saves for these mods in {}; they are still there. \
                 This release saves them in {}: copy slot files across to continue them.",
                legacy.dir.display(),
                legacy.now.display()
            )],
        }),
    }
}

/// Display status of one row in the in-game Mods panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModRowStatus {
    Active,
    EnabledPendingReload,
    ReorderedPendingReload,
    Disabled,
    DisabledPendingReload,
    /// Enabled, but not loading while the list has a problem.
    Waiting,
    /// Shares its id with another pack; none of them loads.
    Duplicate,
    /// A base or sandbox pack placed in the mods folder.
    Misplaced,
    Bypassed,
    Invalid,
}

impl ModRowStatus {
    pub(crate) fn badge_text(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::EnabledPendingReload => "ENABLED (reload)",
            Self::ReorderedPendingReload => "REORDERED (reload)",
            Self::Disabled => "DISABLED",
            Self::DisabledPendingReload => "DISABLED (reload)",
            Self::Waiting => "WAITING",
            Self::Duplicate => "DUPLICATE ID",
            Self::Misplaced => "NOT A MOD",
            Self::Bypassed => "BYPASSED",
            Self::Invalid => "INVALID",
        }
    }
}

/// Follow an editable pack by ID across a reorder. Multiple invalid or
/// duplicate copies can claim that same ID, so follow each by source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RowKey {
    Pack(String),
    Folder(String),
}

/// One row shown in the in-game Mods manager panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModListRow {
    pub(crate) key: RowKey,
    pub(crate) load_slot: Option<usize>,
    /// Pack id, or the folder for a pack whose `mod.json` failed.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: Option<String>,
    pub(crate) total_conversion: bool,
    pub(crate) requires: Vec<String>,
    /// What the resolver says is wrong with this pack.
    pub(crate) problems: Vec<String>,
    pub(crate) status: ModRowStatus,
    /// Target `enabled` value if the player presses the row's switch;
    /// `None` when the row cannot be switched.
    pub(crate) toggle: Option<bool>,
    pub(crate) can_move_up: bool,
    pub(crate) can_move_down: bool,
}

/// Complete view model for the in-game Mods panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModListView {
    pub(crate) source_summary: String,
    pub(crate) save_profile_label: String,
    pub(crate) read_only_note: Option<String>,
    /// Why the draft cannot load, when it cannot.
    pub(crate) problem: Option<String>,
    pub(crate) rows: Vec<ModListRow>,
    pub(crate) can_reload: bool,
    pub(crate) can_suggest: bool,
    pub(crate) can_rescan: bool,
}

/// Mod presentation context retained by `Field` for the title screen.
#[derive(Clone, Debug)]
pub(crate) struct ModTitleState {
    pub(crate) source: ModSourceMode,
    /// The root the run loaded, which the Mods screen scans against.
    pub(crate) base_pack: PathBuf,
    /// The mods loading now (a total conversion first), for the banner.
    pub(crate) active: Vec<ActivePack>,
    /// Every pack loading now, root first.
    pub(crate) loaded: Vec<PackId>,
    pub(crate) discovered_count: usize,
    pub(crate) save_notice: Option<SaveProfileNotice>,
    /// The player's entries as `settings.json` keeps them.
    pub(crate) saved: ModSettings,
    pub(crate) save_dir: Option<PathBuf>,
    /// Whether Apply may write `settings.json` (never in a verification run).
    pub(crate) settings_writable: bool,
}

impl ModTitleState {
    /// Initial boot and hot reload use the same list and write policy.
    pub(crate) fn from_store(
        source: ModSourceMode,
        base_pack: &Path,
        overlay: &PackOverlay,
        store: &crate::settings_store::SettingsStore,
    ) -> Self {
        Self::new(
            source,
            base_pack,
            overlay,
            store.mods().clone(),
            store.can_save(),
        )
    }

    fn new(
        source: ModSourceMode,
        base_pack: &Path,
        overlay: &PackOverlay,
        saved: ModSettings,
        settings_writable: bool,
    ) -> Self {
        let game_root = |p: &&ActivePack| matches!(p.kind, PackKind::Base | PackKind::Sandbox);
        let discovered_count = manager_state::count_discovered_mods(&source, base_pack);
        Self {
            source,
            base_pack: base_pack.to_path_buf(),
            active: overlay
                .all_packs()
                .filter(|p| !game_root(p))
                .cloned()
                .collect(),
            loaded: overlay.all_packs().map(|p| p.id.clone()).collect(),
            discovered_count,
            save_notice: None,
            saved,
            save_dir: None,
            settings_writable,
        }
    }

    /// Attaches where saves go and what the run should be told about them.
    pub(crate) fn with_saves(
        mut self,
        save_dir: Option<PathBuf>,
        notice: Option<SaveProfileNotice>,
    ) -> Self {
        self.save_dir = save_dir;
        self.save_notice = notice;
        self
    }

    /// True iff any title-screen mod HUD or save notice could ever be shown.
    /// When false (all pure vanilla runs), `Field` allocates zero overlay nodes.
    pub(crate) fn needs_title_overlay(&self) -> bool {
        let vis = title_hud_visibility(
            TitlePhase::Menu,
            &self.active,
            self.discovered_count,
            &self.source,
            self.save_notice.as_ref(),
            false,
        );
        vis.show_active_mods_banner || vis.show_mods_button || vis.show_save_notice
    }
}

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
        match crate::mod_boot::boot(source, folder, base_pack, &saved) {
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
