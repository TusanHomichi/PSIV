//! Engine-free view models, visibility rules, and formatting helpers for
//! in-game mod UI: startup error screen, title-screen active mods indicator,
//! lightweight Mods manager panel, and save-profile mismatch notices (#785).

pub mod manager_state;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

pub use kit_pack::PackId;
use kit_pack::PackKind;
use psiv_data::mods::ActivePack;
use psiv_data::{ModSettings, PackOverlay};
use psiv_runtime::TitlePhase;

use crate::install::ModSourceMode;
use crate::mod_boot::ModBootFailure;
use crate::save_dir::SaveProfileNotice;
use crate::settings_store::SettingsStore;

/// Maximum active mod names listed inline on the title-screen corner badge
/// before summarizing the rest as `(+N more)`.
const MAX_INLINE_ACTIVE_MODS: usize = 3;

/// Maximum per-row problem lines displayed before summarizing overflow.
pub const MAX_ROW_PROBLEMS: usize = 3;

/// Pure view model for the on-screen mod load error screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModErrorView {
    pub headline: String,
    pub subtitle: String,
    pub mod_label: String,
    pub file_label: String,
    pub detail: String,
    /// The button that switches the named mod off, and the entries it saves.
    pub disable: Option<(String, ModSettings)>,
    /// The resolver's order, when the order alone is the problem.
    pub suggestion: Option<ModSettings>,
    pub recovery_hint: String,
}

impl ModErrorView {
    /// The error screen for `failure`; the fixes that save entries are
    /// offered only when `settings.json` may be written.
    pub fn from_failure(failure: &ModBootFailure, settings_writable: bool) -> Self {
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
            ModSourceMode::Unconfigured => {
                "Launch unmodified below or pass a mod folder to retry.".to_owned()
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
pub struct TitleHudVisibility {
    pub show_active_mods_banner: bool,
    pub show_mods_button: bool,
    pub show_save_notice: bool,
}

/// Whether `phase` is an interactive title phase where mod HUD elements may
/// appear (never over the Sega logo, initial reveal animation, or Sound Test).
pub fn is_interactive_title_phase(phase: TitlePhase) -> bool {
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
pub fn title_hud_visibility(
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
    if matches!(
        source,
        ModSourceMode::Unconfigured | ModSourceMode::DisabledByEnv { .. }
    ) {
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
pub fn format_active_mods_banner(active_mods: &[ActivePack]) -> Option<String> {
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
pub fn format_mods_button_label(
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
pub struct SaveNoticeView {
    pub title: String,
    pub details: Vec<String>,
}

/// Formats a [`SaveProfileNotice`] for the in-game title/continue banner.
/// Returns `None` for an empty diff (negative control).
pub fn format_save_profile_notice(notice: &SaveProfileNotice) -> Option<SaveNoticeView> {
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
pub enum ModRowStatus {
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
    pub fn badge_text(self) -> &'static str {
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
pub enum RowKey {
    Pack(String),
    Folder(String),
}

/// One row shown in the in-game Mods manager panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModListRow {
    pub key: RowKey,
    pub load_slot: Option<usize>,
    /// Pack id, or the folder for a pack whose `mod.json` failed.
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub total_conversion: bool,
    pub requires: Vec<String>,
    /// What the resolver says is wrong with this pack.
    pub problems: Vec<String>,
    pub status: ModRowStatus,
    /// Target `enabled` value if the player presses the row's switch;
    /// `None` when the row cannot be switched.
    pub toggle: Option<bool>,
    pub can_move_up: bool,
    pub can_move_down: bool,
}

/// Formats one row's primary heading line with slot prefix, name, version,
/// bracketed pack id, and `[TOTAL CONVERSION]` badge when applicable.
pub fn format_row_title(row: &ModListRow) -> String {
    let prefix = row.load_slot.map_or("--".to_owned(), |s| format!("#{s}"));
    let ver = if row.version.is_empty() {
        String::new()
    } else {
        format!(" v{}", row.version)
    };
    let tc = if row.total_conversion {
        "  [TOTAL CONVERSION]"
    } else {
        ""
    };
    format!("{prefix}  {}{ver}  [{}]{tc}", row.name, row.id)
}

/// Complete view model for the in-game Mods panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModListView {
    pub source_summary: String,
    pub save_profile_label: String,
    pub read_only_note: Option<String>,
    /// Why the draft cannot load, when it cannot.
    pub problem: Option<String>,
    pub rows: Vec<ModListRow>,
    pub can_reload: bool,
    pub can_suggest: bool,
    pub can_rescan: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowFocusKind {
    #[default]
    Toggle,
    MoveUp,
    MoveDown,
}

/// Pure focus and selection tracker for the Mods manager panel so rebuilding
/// rows on enable/disable or load-order moves restores focus onto the same row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModListNav {
    selected_index: usize,
    tracked: Option<RowKey>,
    focus_kind: RowFocusKind,
}

impl ModListNav {
    pub const fn selected_index(&self) -> usize {
        self.selected_index
    }

    pub const fn focus_kind(&self) -> RowFocusKind {
        self.focus_kind
    }

    pub fn track_action(&mut self, mod_id: &str, focus_kind: RowFocusKind) {
        self.tracked = Some(RowKey::Pack(mod_id.to_owned()));
        self.focus_kind = focus_kind;
    }

    /// Reconciles selection against rebuilt `keys`, following the tracked
    /// pack or folder to its new index when reordered.
    pub fn sync_rows(&mut self, keys: &[RowKey]) -> Option<usize> {
        if keys.is_empty() {
            self.selected_index = 0;
            self.tracked = None;
            return None;
        }
        if let Some(tracked) = self.tracked.as_ref()
            && let Some(idx) = keys.iter().position(|key| key == tracked)
        {
            self.selected_index = idx;
            return Some(idx);
        }
        self.selected_index = self.selected_index.min(keys.len() - 1);
        self.tracked = Some(keys[self.selected_index].clone());
        Some(self.selected_index)
    }

    /// Moves selection up or down with wrap-around across `keys`.
    pub fn move_selection(&mut self, delta: i32, keys: &[RowKey]) -> bool {
        if keys.is_empty() || delta == 0 {
            return false;
        }
        let prev = self.selected_index.min(keys.len() - 1);
        let next =
            (prev as isize + delta.signum() as isize).rem_euclid(keys.len() as isize) as usize;
        self.selected_index = next;
        self.tracked = Some(keys[next].clone());
        self.focus_kind = RowFocusKind::Toggle;
        next != prev
    }

    /// Moves selection directly to `index` (clamped inside `keys`) when `keys` is non-empty.
    pub fn select_index(&mut self, index: usize, keys: &[RowKey]) -> bool {
        if keys.is_empty() {
            return false;
        }
        let prev = self.selected_index.min(keys.len() - 1);
        let next = index.min(keys.len() - 1);
        self.selected_index = next;
        self.tracked = Some(keys[next].clone());
        self.focus_kind = RowFocusKind::Toggle;
        next != prev
    }
}

/// Mod presentation context retained by the desktop host for the title screen.
#[derive(Clone, Debug)]
pub struct ModTitleState {
    pub source: ModSourceMode,
    /// The root the run loaded, which the Mods screen scans against.
    pub base_pack: PathBuf,
    /// The mods loading now (a total conversion first), for the banner.
    pub active: Vec<ActivePack>,
    /// Every pack loading now, root first.
    pub loaded: Vec<PackId>,
    pub discovered_count: usize,
    pub save_notice: Option<SaveProfileNotice>,
    /// The player's entries as `settings.json` keeps them.
    pub saved: ModSettings,
    pub save_dir: Option<PathBuf>,
    /// Whether Apply may write `settings.json` (never in a verification run).
    pub settings_writable: bool,
}

impl ModTitleState {
    /// Initial boot and hot reload use the same list and write policy.
    pub fn from_store(
        source: ModSourceMode,
        base_pack: &Path,
        overlay: &PackOverlay,
        store: &SettingsStore,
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
    pub fn with_saves(
        mut self,
        save_dir: Option<PathBuf>,
        notice: Option<SaveProfileNotice>,
    ) -> Self {
        self.save_dir = save_dir;
        self.save_notice = notice;
        self
    }

    /// True iff any title-screen mod HUD or save notice could ever be shown.
    /// When false (all pure vanilla runs), the host allocates zero overlay nodes.
    pub fn needs_title_overlay(&self) -> bool {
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
