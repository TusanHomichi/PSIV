//! The Mods screen's model: the packs its source holds, resolved by the kit
//! against the player's draft entries ([`ModCatalog::plan`]), as the rows
//! and actions the overlay draws.
//!
//! Pure (no Godot), so tests cover it directly. Nothing here writes: Apply
//! validates the draft exactly as the next boot will ([`crate::mod_boot::boot`])
//! and hands the host the entries to save in `settings.json`.

use std::path::Path;

use kit_pack::resolver::{PlanRow, ResolvedPlan, RowState};
use kit_pack::{PackId, PackKind};
use psiv_data::ModSettings;
use psiv_data::mods::{
    ModCatalog, ModError, Selection, effective_entries, entries_to_save, has_unreadable_packs,
    plan_problem,
};

use crate::install::{IgnoredModSource, ModSourceMode};
use crate::mod_ui::{ModListRow, ModListView, ModRowStatus, ModTitleState, RowKey};

/// What Apply asks the host to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModsRequest {
    /// Save these entries, then reload with mods on.
    Save(ModSettings),
    /// Reload with mods on, saving nothing (lifting a session bypass of a
    /// read-only `PSIV_MODS` list).
    Reload,
}

/// Where the Mods screen reads packs from: the folder or the `PSIV_MODS`
/// list the run uses (or bypasses); nothing when `PSIV_MODS` disables mods.
pub fn ui_selection(source: &ModSourceMode) -> Option<Selection> {
    match source {
        ModSourceMode::Directory { mods_dir }
        | ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory { mods_dir },
        } => Some(Selection::Folder(mods_dir.clone())),
        ModSourceMode::ExplicitPaths { paths }
        | ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::ExplicitPaths { paths },
        } => Some(Selection::Paths(paths.clone())),
        ModSourceMode::Unconfigured | ModSourceMode::DisabledByEnv { .. } => None,
    }
}

/// Whether the player's entries in `settings.json` decide the list.
fn edits_settings(source: &ModSourceMode) -> bool {
    matches!(ui_selection(source), Some(Selection::Folder(_)))
}

fn bypassed(source: &ModSourceMode) -> bool {
    matches!(source, ModSourceMode::IgnoredForSession { .. })
}

/// How many mods the source holds, readable or not.
pub fn count_discovered_mods(source: &ModSourceMode, base_pack: &Path) -> usize {
    match ui_selection(source) {
        Some(Selection::Paths(paths)) => paths.len(),
        Some(selection) => ModCatalog::scan(base_pack, &selection)
            .map_or(0, |c| c.mods().count() + c.unreadable().len()),
        None => 0,
    }
}

/// The Mods screen's state while it is open.
#[derive(Debug)]
pub struct ManagerModel {
    state: ModTitleState,
    catalog: Option<Result<ModCatalog, ModError>>,
    /// The saved entries as the resolver keeps them: what loads now.
    baseline: ModSettings,
    /// The entries the player is editing.
    pub draft: ModSettings,
}

impl ManagerModel {
    /// Scans `state`'s source and starts the draft from the saved entries
    /// as the resolver keeps them (new mods added, stale ones dropped).
    pub fn scan(state: &ModTitleState) -> Self {
        let catalog = ui_selection(&state.source)
            .map(|selection| ModCatalog::scan(&state.base_pack, &selection));
        let draft = match &catalog {
            Some(Ok(catalog)) => effective_entries(&state.saved, &catalog.plan(&state.saved)),
            _ => state.saved.clone(),
        };
        Self {
            state: state.clone(),
            catalog,
            baseline: draft.clone(),
            draft,
        }
    }

    /// Carries `draft` (the entries edited before a rescan) over to what
    /// the new scan found.
    pub fn rebase(&mut self, draft: ModSettings) {
        if let Some(Ok(catalog)) = &self.catalog {
            self.draft = effective_entries(&draft, &catalog.plan(&draft));
        }
    }

    /// How many mods the scan found, readable or not.
    pub fn discovered_count(&self) -> usize {
        match &self.catalog {
            Some(Ok(catalog)) => catalog.mods().count() + catalog.unreadable().len(),
            _ => 0,
        }
    }

    fn plan(&self) -> Option<(&ModCatalog, ResolvedPlan)> {
        match &self.catalog {
            Some(Ok(catalog)) => Some((catalog, catalog.plan(&self.draft))),
            _ => None,
        }
    }

    /// Editing requires the folder list, writable settings and a complete scan.
    fn editable(&self, plan: &ResolvedPlan) -> bool {
        self.state.settings_writable
            && edits_settings(&self.state.source)
            && !has_unreadable_packs(plan)
    }

    /// Switches `id` on or off in the draft.
    pub fn toggle(&mut self, id: &PackId, enabled: bool) {
        if !kit_pack::resolver::set_enabled(&mut self.draft.entries, id, enabled) {
            self.draft.entries.push(kit_pack::ModEntry {
                id: id.clone(),
                enabled,
            });
        }
    }

    /// Moves `id` one place up (`-1`) or down (`+1`) among the draft entries.
    pub fn move_entry(&mut self, id: &PackId, delta: isize) -> bool {
        let Some(at) = self.draft.entries.iter().position(|e| &e.id == id) else {
            return false;
        };
        let Some(to) = at
            .checked_add_signed(delta)
            .filter(|&to| to < self.draft.entries.len() && to != at)
        else {
            return false;
        };
        kit_pack::resolver::move_entry(&mut self.draft.entries, id, to)
    }

    /// Replaces the draft with the resolver's one-click order.
    pub fn apply_suggestion(&mut self) -> bool {
        let Some(suggestion) = self.plan().and_then(|(_, plan)| plan.suggestion) else {
            return false;
        };
        self.draft.entries = suggestion.entries;
        true
    }

    /// What Apply asks for, once the draft loads exactly as the next boot
    /// will load it (a fresh scan, the same checks).
    ///
    /// # Errors
    ///
    /// The draft cannot be saved (a pack could not be read) or would not
    /// load; the error names the first problem.
    pub fn prevalidate(&self) -> Result<ModsRequest, ModError> {
        if !edits_settings(&self.state.source) {
            return Ok(ModsRequest::Reload);
        }
        if !self.state.settings_writable {
            return Err(ModError::new(
                "mods",
                "settings.json",
                "settings are read-only this session",
            ));
        }
        let Some((_, plan)) = self.plan() else {
            return Err(self.scan_error());
        };
        let entries = entries_to_save(&plan, &self.draft)?;
        let Some(Selection::Folder(mods_dir)) = ui_selection(&self.state.source) else {
            return Ok(ModsRequest::Reload);
        };
        let folder = ModCatalog::scan(&self.state.base_pack, &Selection::Folder(mods_dir.clone()));
        let source = ModSourceMode::Directory { mods_dir };
        crate::mod_boot::boot(source, folder, &self.state.base_pack, &entries)
            .map_err(|failure| failure.error)?;
        Ok(ModsRequest::Save(entries))
    }

    fn scan_error(&self) -> ModError {
        match &self.catalog {
            Some(Err(error)) => error.clone(),
            _ => ModError::new("mods", "mods", "this run loads no mods"),
        }
    }

    /// The rows and actions to draw.
    pub fn view(&self) -> ModListView {
        let source_summary = source_summary(&self.state.source);
        let save_profile_label = self.save_label();
        let Some((catalog, plan)) = self.plan() else {
            let read_only_note = match &self.catalog {
                Some(Err(error)) => Some(format!("The mods could not be listed: {error}")),
                _ if matches!(self.state.source, ModSourceMode::Unconfigured) => Some(
                    "No mod folder is configured for this session. Launch with --mods-dir <DIR> and --settings <FILE> to switch and reorder mods."
                        .to_owned(),
                ),
                _ => Some(
                    "Unset PSIV_MODS to discover and switch mods from your mods/ folder."
                        .to_owned(),
                ),
            };
            return ModListView {
                source_summary,
                save_profile_label,
                read_only_note,
                problem: None,
                rows: Vec::new(),
                can_reload: false,
                can_suggest: false,
                can_rescan: self.catalog.is_some(),
            };
        };
        let editable = self.editable(&plan);
        let rows: Vec<ModListRow> = plan
            .rows
            .iter()
            .filter(|row| !is_game_root(row))
            .map(|row| self.row(catalog, &plan, row, editable))
            .collect();
        let rows = with_moves(rows, editable);
        let changed = self.draft != self.baseline
            || (plan.load_order != self.state.loaded && !plan.load_order.is_empty());
        ModListView {
            source_summary,
            save_profile_label,
            read_only_note: self.read_only_note(&plan),
            problem: plan_problem(&plan).map(|e| e.to_string()),
            rows,
            can_reload: (editable && changed)
                || (bypassed(&self.state.source)
                    && (self.state.settings_writable || !edits_settings(&self.state.source))),
            can_suggest: editable && plan.suggestion.is_some(),
            can_rescan: true,
        }
    }

    fn read_only_note(&self, plan: &ResolvedPlan) -> Option<String> {
        if !self.state.settings_writable {
            return Some(
                "Settings are read-only this session. Mod changes cannot be saved.".to_owned(),
            );
        }
        if !edits_settings(&self.state.source) {
            return Some(if bypassed(&self.state.source) {
                "Loaded from PSIV_MODS (read-only). Fix the listed paths or unset PSIV_MODS, then reload."
                    .to_owned()
            } else {
                "Loaded from PSIV_MODS (read-only). Unset PSIV_MODS to switch mods in-game."
                    .to_owned()
            });
        }
        has_unreadable_packs(plan).then(|| {
            "A mod could not be read and was skipped, so the list stays as saved until it can be read."
                .to_owned()
        })
    }

    fn save_label(&self) -> String {
        let place = self.state.save_dir.as_ref().map_or_else(
            || "none (this run names no save folder)".to_owned(),
            |d| d.display().to_string(),
        );
        format!("Saves: {place}  (mods that change game data keep their own; may change on reload)")
    }

    fn row(
        &self,
        catalog: &ModCatalog,
        plan: &ResolvedPlan,
        row: &PlanRow,
        editable: bool,
    ) -> ModListRow {
        // An ID is a setting shared by all copies. The name, description
        // and dependencies belong to the folder that supplied this row.
        let manifest = catalog
            .mods()
            .find(|f| {
                f.path.as_deref() == Some(Path::new(&row.source))
                    || Path::new(&f.label) == Path::new(&row.source)
            })
            .map(|f| &f.pack.manifest);
        let id = row
            .id
            .as_ref()
            .map_or_else(|| row.source.clone(), ToString::to_string);
        let status = self.status(row);
        let invalid = catalog
            .unreadable()
            .iter()
            .find(|u| u.source == row.source)
            .map(|u| u.error.detail.clone());
        let togglable = editable
            && row.id.is_some()
            && matches!(
                row.state,
                RowState::Root | RowState::Active { .. } | RowState::Disabled | RowState::Waiting
            );
        ModListRow {
            key: match row.state {
                RowState::Invalid | RowState::Duplicate => RowKey::Folder(row.source.clone()),
                _ => RowKey::Pack(id.clone()),
            },
            load_slot: match row.state {
                RowState::Active { position } => Some(position),
                RowState::Root => Some(0),
                _ => None,
            },
            id,
            name: manifest.map_or_else(|| folder_name(&row.source), |m| m.name.clone()),
            version: row
                .version
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            description: invalid.or_else(|| manifest.and_then(|m| m.description.clone())),
            total_conversion: row.kind == Some(PackKind::TotalConversion),
            requires: manifest
                .map(|m| {
                    m.relations
                        .requires
                        .keys()
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            problems: row
                .id
                .as_ref()
                .filter(|_| row.state != RowState::Invalid)
                .map(|id| problems(plan, id))
                .unwrap_or_default(),
            status,
            toggle: togglable.then_some(!row.enabled),
            can_move_up: false,
            can_move_down: false,
        }
    }

    fn status(&self, row: &PlanRow) -> ModRowStatus {
        let loaded = &self.state.loaded;
        let loads_now = row.id.as_ref().is_some_and(|id| loaded.contains(id));
        let enabled_status = |position: usize| {
            let id = row.id.as_ref();
            if bypassed(&self.state.source) {
                ModRowStatus::Bypassed
            } else if loaded.get(position) == id {
                ModRowStatus::Active
            } else if loads_now {
                ModRowStatus::ReorderedPendingReload
            } else {
                ModRowStatus::EnabledPendingReload
            }
        };
        match row.state {
            RowState::Active { position } => enabled_status(position),
            RowState::Root => enabled_status(0),
            RowState::Disabled if loads_now => ModRowStatus::DisabledPendingReload,
            RowState::Disabled | RowState::Replaced => ModRowStatus::Disabled,
            RowState::Waiting => ModRowStatus::Waiting,
            RowState::Duplicate => ModRowStatus::Duplicate,
            RowState::Misplaced => ModRowStatus::Misplaced,
            RowState::Invalid => ModRowStatus::Invalid,
        }
    }
}

/// The game's own root (base or sandbox), never a row of the Mods screen.
fn is_game_root(row: &PlanRow) -> bool {
    matches!(row.state, RowState::Root | RowState::Replaced)
        && matches!(row.kind, Some(PackKind::Base | PackKind::Sandbox))
}

/// Marks which rows can move: those that can be switched, among each other.
fn with_moves(mut rows: Vec<ModListRow>, editable: bool) -> Vec<ModListRow> {
    if !editable {
        return rows;
    }
    let movable: Vec<usize> = (0..rows.len())
        .filter(|&i| rows[i].toggle.is_some())
        .collect();
    for (n, &i) in movable.iter().enumerate() {
        rows[i].can_move_up = n > 0;
        rows[i].can_move_down = n + 1 < movable.len();
    }
    rows
}

/// What the plan says is wrong with `id`.
fn problems(plan: &ResolvedPlan, id: &PackId) -> Vec<String> {
    let mut out = Vec::new();
    for edge in plan.violations.iter().flatten() {
        if &edge.from == id || &edge.to == id {
            out.push(format!("Order: {edge}"));
        }
    }
    for missing in plan.missing.iter().filter(|m| &m.dependent == id) {
        out.push(format!(
            "Requires `{}` {}",
            missing.dependency, missing.range
        ));
    }
    for conflict in &plan.conflicts {
        if &conflict.declared_by == id {
            out.push(format!(
                "Conflicts with `{}` {}",
                conflict.other, conflict.range
            ));
        } else if &conflict.other == id {
            out.push(format!("`{}` conflicts with it", conflict.declared_by));
        }
    }
    out
}

fn folder_name(source: &str) -> String {
    Path::new(source)
        .file_name()
        .map_or_else(|| source.to_owned(), |n| n.to_string_lossy().into_owned())
}

fn source_summary(source: &ModSourceMode) -> String {
    match source {
        ModSourceMode::Directory { mods_dir } => format!("Folder: {}", mods_dir.display()),
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory { mods_dir },
        } => format!("Mods bypassed for this session  ·  {}", mods_dir.display()),
        ModSourceMode::ExplicitPaths { paths } => {
            format!("PSIV_MODS override ({} path(s))", paths.len())
        }
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::ExplicitPaths { paths },
        } => format!(
            "PSIV_MODS override bypassed for this session ({} path(s))",
            paths.len()
        ),
        ModSourceMode::Unconfigured => "No mod folder configured for this session".to_owned(),
        ModSourceMode::DisabledByEnv { raw } => format!("Mods disabled by PSIV_MODS={raw}"),
    }
}
