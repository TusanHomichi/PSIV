//! Unified `kit-ui::cli` mod inspection, validation, and scaffolding built on
//! PSIV's bounded discovery (`BoundedPackSource`), full mount + rules +
//! `kit-wasm` + presentation + optional backend shader validator pipeline.

use kit_pack::saves::SaveScope;
use kit_pack::scaffold::vscode_schema_settings;
use kit_pack::{PackId, PackKind};
use kit_ui::cli::{
    InvalidPackSummary, ModInspectReport, ModPackSummary, ModValidateReport, ScaffoldOptions,
    scaffold_mod_dir,
};
use psiv_data::ModSettings;
use psiv_data::mods::schema_gen::editor_schema_mappings;
use psiv_data::mods::{
    MOD_MANIFEST_FILE, ModCatalog, ModError, SLOT_BATTLE_OVERLAY, SLOT_POST_CRT, Selection,
    plan_problem,
};
use psiv_runtime::PsivModRuntime;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

/// Full PSIV mod inspection report extending [`kit_ui::cli::ModInspectReport`]
/// with WASM provider, shader, theme, audio-cue, and warning summaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PsivModInspectReport {
    /// Standard `kit-ui` catalog inspection report fields.
    #[serde(flatten)]
    pub base: ModInspectReport,
    /// Active compiled WASM providers (`slot <- pack:module#export`).
    pub wasm_providers: Vec<String>,
    /// Active validated shader overrides (`slot <- pack`).
    pub active_shaders: Vec<String>,
    /// Number of mod theme tokens applied.
    pub theme_tokens: usize,
    /// Number of logical audio cues defined.
    pub audio_cues: usize,
    /// Non-fatal diagnostics (shader fallbacks, Naga warnings, etc.).
    pub warnings: Vec<String>,
}

impl PsivModInspectReport {
    /// Builds a structured error report (used for CLI argument errors under `--json`).
    #[must_use]
    pub fn from_error(message: impl Into<String>) -> Self {
        let msg = message.into();
        Self {
            base: ModInspectReport {
                ready: false,
                plan_summary: msg.clone(),
                load_order: Vec::new(),
                save_scope: None,
                stack_fingerprint: None,
                stack_fingerprint_error: None,
                incomplete_scan: false,
                packs: Vec::new(),
                invalid: Vec::new(),
                ignored: Vec::new(),
                mount_errors: vec![msg],
            },
            wasm_providers: Vec::new(),
            active_shaders: Vec::new(),
            theme_tokens: 0,
            audio_cues: 0,
            warnings: Vec::new(),
        }
    }

    /// Whether mounting, rules, WASM, and scenes all succeeded cleanly.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.base.ready && self.base.invalid.is_empty() && self.base.mount_errors.is_empty()
    }

    /// Formats a clean human-readable terminal report.
    #[must_use]
    pub fn format_human(&self) -> String {
        let mut out = self.base.format_human();
        if !self.wasm_providers.is_empty() {
            let _ = writeln!(out, "WASM providers ({}):", self.wasm_providers.len());
            for item in &self.wasm_providers {
                let _ = writeln!(out, "  - {item}");
            }
        }
        if !self.active_shaders.is_empty() {
            let _ = writeln!(out, "Active shaders ({}):", self.active_shaders.len());
            for item in &self.active_shaders {
                let _ = writeln!(out, "  - {item}");
            }
        }
        if self.theme_tokens > 0 || self.audio_cues > 0 {
            let _ = writeln!(
                out,
                "Presentation: {} theme token(s), {} audio cue(s)",
                self.theme_tokens, self.audio_cues
            );
        }
        if !self.warnings.is_empty() {
            let _ = writeln!(out, "Warnings ({}):", self.warnings.len());
            for w in &self.warnings {
                let _ = writeln!(out, "  - {w}");
            }
        }
        out
    }
}

/// Full PSIV mod validation report extending [`kit_ui::cli::ModValidateReport`]
/// with shader/presentation warnings, WASM provider count, and compiled scenes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PsivModValidateReport {
    /// Standard `kit-ui` catalog validation report fields.
    #[serde(flatten)]
    pub base: ModValidateReport,
    /// Number of compiled sandboxed WASM providers.
    pub wasm_providers: usize,
    /// Number of compiled mod scenes.
    pub scenes_compiled: usize,
    /// Shader fallback and presentation diagnostics.
    pub warnings: Vec<String>,
}

impl PsivModValidateReport {
    /// Builds a structured error report (used for CLI argument errors under `--json`).
    #[must_use]
    pub fn from_error(message: impl Into<String>) -> Self {
        let msg = message.into();
        Self {
            base: ModValidateReport {
                ok: false,
                plan_summary: msg.clone(),
                load_order: Vec::new(),
                errors: vec![msg],
            },
            wasm_providers: 0,
            scenes_compiled: 0,
            warnings: Vec::new(),
        }
    }

    /// Formats a clean human-readable terminal report.
    #[must_use]
    pub fn format_human(&self) -> String {
        let mut out = self.base.format_human();
        if self.base.ok {
            let _ = writeln!(
                out,
                "Checked: {} WASM provider(s), {} scene(s)",
                self.wasm_providers, self.scenes_compiled
            );
        }
        for w in &self.warnings {
            let _ = writeln!(out, "  warning: {w}");
        }
        out
    }
}

/// Result of scaffolding a starter mod directory via [`kit_ui::cli::scaffold_mod_dir`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PsivScaffoldReport {
    /// `true` when scaffolding succeeded.
    pub ok: bool,
    /// Target directory path.
    pub path: String,
    /// Pack id written to `mod.json`.
    pub id: String,
    /// Files created relative to `path`.
    pub files: Vec<String>,
    /// Error detail when `ok == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PsivScaffoldReport {
    /// Builds a structured error report for CLI argument failures under `--json`.
    #[must_use]
    pub fn from_error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            path: String::new(),
            id: String::new(),
            files: Vec::new(),
            error: Some(message.into()),
        }
    }
}

fn settings_for_selection(catalog: &ModCatalog, selection: &Selection) -> ModSettings {
    match selection {
        Selection::Paths(_) => ModSettings::default(),
        Selection::Folder(_) => ModSettings {
            root: None,
            entries: catalog
                .mods()
                .map(|m| kit_pack::resolver::ModEntry {
                    id: m.pack.manifest.id.clone(),
                    enabled: true,
                })
                .collect(),
        },
    }
}

fn summarize_packs(
    catalog: &ModCatalog,
    root_dir: &Path,
    load_order: &[PackId],
) -> Vec<ModPackSummary> {
    let active: BTreeSet<&str> = load_order.iter().map(PackId::as_str).collect();
    let root = catalog.root();
    let mut packs = vec![ModPackSummary {
        id: root.id.as_str().to_owned(),
        name: root.name.clone(),
        version: root.version.to_string(),
        kind: root.kind.as_str().to_owned(),
        path: Some(root_dir.display().to_string()),
        active: active.contains(root.id.as_str()),
    }];
    for m in catalog.mods() {
        let man = &m.pack.manifest;
        packs.push(ModPackSummary {
            id: man.id.as_str().to_owned(),
            name: man.name.clone(),
            version: man.version.to_string(),
            kind: man.kind.as_str().to_owned(),
            path: m.path.as_ref().map(|p| p.display().to_string()),
            active: active.contains(man.id.as_str()),
        });
    }
    packs
}

fn summarize_invalid(catalog: &ModCatalog) -> Vec<InvalidPackSummary> {
    catalog
        .unreadable()
        .iter()
        .map(|u| InvalidPackSummary {
            label: u.source.clone(),
            id: u.id.as_ref().map(|id| id.as_str().to_owned()),
            error: u.error.to_string(),
        })
        .collect()
}

/// Inspects a root pack and mod selection (`Folder` or explicit `Paths`)
/// strictly through [`ModCatalog::scan`] + [`psiv_data::mods::BoundedPackSource`],
/// running PSIV's full mount, rules, `kit-wasm`, presentation, scene, and
/// optional backend shader compiler checks (e.g. Naga in `psiv-bevy`).
pub fn inspect_stack<F>(
    root_dir: &Path,
    selection: &Selection,
    mut extra_shader_check: F,
) -> PsivModInspectReport
where
    F: FnMut(&str, &str) -> Result<(), String>,
{
    let catalog = match ModCatalog::scan(root_dir, selection) {
        Ok(cat) => cat,
        Err(err) => {
            return PsivModInspectReport {
                base: ModInspectReport {
                    ready: false,
                    plan_summary: format!("failed to open root `{}`", root_dir.display()),
                    load_order: Vec::new(),
                    save_scope: None,
                    stack_fingerprint: None,
                    stack_fingerprint_error: None,
                    incomplete_scan: false,
                    packs: Vec::new(),
                    invalid: vec![InvalidPackSummary {
                        label: root_dir.display().to_string(),
                        id: None,
                        error: err.to_string(),
                    }],
                    ignored: Vec::new(),
                    mount_errors: vec![err.to_string()],
                },
                wasm_providers: Vec::new(),
                active_shaders: Vec::new(),
                theme_tokens: 0,
                audio_cues: 0,
                warnings: Vec::new(),
            };
        }
    };

    let settings = settings_for_selection(&catalog, selection);
    let plan = catalog.plan(&settings);
    let plan_summary = plan.describe_plan();
    let load_order: Vec<String> = plan
        .load_order
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    let packs = summarize_packs(&catalog, root_dir, &plan.load_order);
    let invalid = summarize_invalid(&catalog);
    let incomplete_scan = catalog.migration_scan().gap().is_some();

    let mut ready = plan.status == kit_pack::resolver::PlanStatus::Ready;
    let mut save_scope = None;
    let mut stack_fingerprint = None;
    let mut stack_fingerprint_error = None;
    let mut mount_errors = Vec::new();
    let mut wasm_providers = Vec::new();
    let mut active_shaders = Vec::new();
    let mut theme_tokens = 0usize;
    let mut audio_cues = 0usize;
    let mut warnings = Vec::new();

    if matches!(selection, Selection::Paths(_)) && !catalog.unreadable().is_empty() {
        ready = false;
        for bad in catalog.unreadable() {
            push_unique(&mut mount_errors, bad.error.to_string());
        }
    } else if let Some(problem) = plan_problem(&plan) {
        ready = false;
        push_unique(&mut mount_errors, problem.to_string());
    } else {
        match catalog.load_validated(&plan) {
            Err(err) => {
                push_unique(&mut mount_errors, err.to_string());
            }
            Ok((overlay, validated)) => {
                save_scope = Some(match &overlay.save_plan().scope {
                    SaveScope::Vanilla => "vanilla".to_owned(),
                    SaveScope::Profile { slug } => slug.clone(),
                });
                if let Some(fp_res) = overlay.stack_fingerprint() {
                    match fp_res {
                        Ok(fp) => stack_fingerprint = Some(fp.sha256),
                        Err(err) => stack_fingerprint_error = Some(err.to_string()),
                    }
                }
                if let Err(err) = PsivModRuntime::from_compiled_rules(overlay.compiled_rules()) {
                    push_unique(&mut mount_errors, err);
                }
                for (&event_id, program) in overlay.mod_scenes() {
                    if let Err(err) =
                        psiv_runtime::compile_data_scene(program, &validated.game_data)
                    {
                        let (mod_id, file) = overlay
                            .mod_scene_source(event_id)
                            .unwrap_or(("unknown", "scenes"));
                        push_unique(
                            &mut mount_errors,
                            ModError::new(
                                mod_id,
                                file,
                                format!("scene 0x{event_id:04X} ({}): {err}", program.name),
                            )
                            .to_string(),
                        );
                    }
                }
                for prov in &overlay.compiled_rules().wasm_providers {
                    wasm_providers.push(format!(
                        "{} <- {}:{}#{}",
                        prov.slot, prov.pack, prov.module_path, prov.export
                    ));
                }
                let pres = overlay.compiled_presentation();
                theme_tokens = pres.theme.colors.len()
                    + pres.theme.spacing.len()
                    + pres.theme.borders.len()
                    + pres.theme.fonts.len();
                audio_cues = pres.audio_cues.cues.len();
                for diag in pres.all_shader_diagnostics() {
                    for err in diag.errors {
                        warnings.push(format!(
                            "shader `{}` (pack `{}`): {err}",
                            diag.slot_id, diag.owner
                        ));
                    }
                }
                for slot_id in [SLOT_POST_CRT, SLOT_BATTLE_OVERLAY] {
                    if let Some(resolved) = pres.shaders.resolve(slot_id)
                        && let Some(owner) = resolved.owner
                    {
                        match extra_shader_check(slot_id, resolved.wgsl) {
                            Ok(()) => {
                                active_shaders.push(format!("{slot_id} <- {owner}"));
                            }
                            Err(reason) => {
                                warnings.push(format!(
                                    "shader `{slot_id}` (pack `{owner}`): backend validation failed: {reason}"
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    PsivModInspectReport {
        base: ModInspectReport {
            ready,
            plan_summary,
            load_order,
            save_scope,
            stack_fingerprint,
            stack_fingerprint_error,
            incomplete_scan,
            packs,
            invalid,
            ignored: Vec::new(),
            mount_errors,
        },
        wasm_providers,
        active_shaders,
        theme_tokens,
        audio_cues,
        warnings,
    }
}

/// Strictly validates a root pack and mod selection (`Folder` or explicit
/// `Paths`) through [`ModCatalog::scan`] + [`psiv_data::mods::BoundedPackSource`],
/// running PSIV's full rules, `kit-wasm`, presentation, scene, and optional
/// backend shader checks.
///
/// When `strict` is `true`, any shader/presentation warning also fails
/// validation (`base.ok == false`).
pub fn validate_stack<F>(
    root_dir: &Path,
    selection: &Selection,
    strict: bool,
    mut extra_shader_check: F,
) -> PsivModValidateReport
where
    F: FnMut(&str, &str) -> Result<(), String>,
{
    let catalog = match ModCatalog::scan(root_dir, selection) {
        Ok(cat) => cat,
        Err(err) => {
            return PsivModValidateReport {
                base: ModValidateReport {
                    ok: false,
                    plan_summary: format!("failed to open root `{}`", root_dir.display()),
                    load_order: Vec::new(),
                    errors: vec![err.to_string()],
                },
                wasm_providers: 0,
                scenes_compiled: 0,
                warnings: Vec::new(),
            };
        }
    };

    let settings = settings_for_selection(&catalog, selection);
    let plan = catalog.plan(&settings);
    let plan_summary = plan.describe_plan();
    let load_order: Vec<String> = plan
        .load_order
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    let mut errors: Vec<String> = catalog
        .unreadable()
        .iter()
        .map(|bad| bad.error.to_string())
        .collect();
    let mut wasm_providers = 0usize;
    let mut scenes_compiled = 0usize;
    let mut warnings = Vec::new();

    if let Some(problem) = plan_problem(&plan) {
        push_unique(&mut errors, problem.to_string());
    } else if errors.is_empty() {
        match catalog.load_validated(&plan) {
            Err(err) => push_unique(&mut errors, err.to_string()),
            Ok((overlay, validated)) => {
                if let Err(err) = PsivModRuntime::from_compiled_rules(overlay.compiled_rules()) {
                    push_unique(&mut errors, err);
                }
                wasm_providers = overlay.compiled_rules().wasm_providers.len();
                for (&event_id, program) in overlay.mod_scenes() {
                    match psiv_runtime::compile_data_scene(program, &validated.game_data) {
                        Ok(_) => scenes_compiled += 1,
                        Err(err) => {
                            let (mod_id, file) = overlay
                                .mod_scene_source(event_id)
                                .unwrap_or(("unknown", "scenes"));
                            push_unique(
                                &mut errors,
                                ModError::new(
                                    mod_id,
                                    file,
                                    format!("scene 0x{event_id:04X} ({}): {err}", program.name),
                                )
                                .to_string(),
                            );
                        }
                    }
                }
                let pres = overlay.compiled_presentation();
                for diag in pres.all_shader_diagnostics() {
                    for err in diag.errors {
                        warnings.push(format!(
                            "shader `{}` (pack `{}`): {err}",
                            diag.slot_id, diag.owner
                        ));
                    }
                }
                for slot_id in [SLOT_POST_CRT, SLOT_BATTLE_OVERLAY] {
                    if let Some(resolved) = pres.shaders.resolve(slot_id)
                        && let Some(owner) = resolved.owner
                        && let Err(reason) = extra_shader_check(slot_id, resolved.wgsl)
                    {
                        warnings.push(format!(
                            "shader `{slot_id}` (pack `{owner}`): backend validation failed: {reason}"
                        ));
                    }
                }
            }
        }
    }

    if strict && !warnings.is_empty() {
        for w in &warnings {
            push_unique(&mut errors, format!("strict warning: {w}"));
        }
    }
    let ok = errors.is_empty();

    PsivModValidateReport {
        base: ModValidateReport {
            ok,
            plan_summary,
            load_order,
            errors,
        },
        wasm_providers,
        scenes_compiled,
        warnings,
    }
}

/// Scaffolds a valid starter mod directory using [`kit_ui::cli::scaffold_mod_dir`]
/// for overlays, or a complete minimal standalone PSIV root pack (passing
/// `validate --root <dir>` out of the box) for [`PackKind::TotalConversion`].
#[must_use]
pub fn scaffold_starter_mod(
    target_dir: &Path,
    id: &str,
    name: Option<&str>,
    kind: PackKind,
    base_id: Option<&str>,
    schemas_rel_path: Option<&str>,
) -> PsivScaffoldReport {
    let parsed_id = match PackId::new(id) {
        Ok(id) => id,
        Err(err) => {
            return PsivScaffoldReport {
                ok: false,
                path: target_dir.display().to_string(),
                id: id.to_owned(),
                files: Vec::new(),
                error: Some(format!("invalid pack id `{id}`: {err}")),
            };
        }
    };
    let display_name = name.unwrap_or(id);
    if display_name.trim().is_empty() {
        return PsivScaffoldReport {
            ok: false,
            path: target_dir.display().to_string(),
            id: id.to_owned(),
            files: Vec::new(),
            error: Some("scaffold pack name must not be empty".to_owned()),
        };
    }

    if kind == PackKind::TotalConversion {
        return scaffold_total_conversion(target_dir, &parsed_id, display_name, schemas_rel_path);
    }

    let parsed_base = match base_id {
        Some(raw) => match PackId::new(raw) {
            Ok(id) => Some(id),
            Err(err) => {
                return PsivScaffoldReport {
                    ok: false,
                    path: target_dir.display().to_string(),
                    id: id.to_owned(),
                    files: Vec::new(),
                    error: Some(format!("invalid base id `{raw}`: {err}")),
                };
            }
        },
        None => None,
    };
    let opts = ScaffoldOptions {
        id: parsed_id,
        name: display_name.to_owned(),
        game_namespace: Some("psiv".to_owned()),
        base_id: parsed_base,
        base_version_req: None,
        kind,
        schemas_rel_path: schemas_rel_path.map(str::to_owned),
        schema_mappings: if schemas_rel_path.is_some() {
            editor_schema_mappings()
        } else {
            Vec::new()
        },
    };
    match scaffold_mod_dir(target_dir, &opts) {
        Ok(files) => PsivScaffoldReport {
            ok: true,
            path: target_dir.display().to_string(),
            id: id.to_owned(),
            files,
            error: None,
        },
        Err(err) => PsivScaffoldReport {
            ok: false,
            path: target_dir.display().to_string(),
            id: id.to_owned(),
            files: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

fn scaffold_total_conversion(
    target_dir: &Path,
    id: &PackId,
    name: &str,
    schemas_rel_path: Option<&str>,
) -> PsivScaffoldReport {
    let fail = |msg: String| PsivScaffoldReport {
        ok: false,
        path: target_dir.display().to_string(),
        id: id.as_str().to_owned(),
        files: Vec::new(),
        error: Some(msg),
    };
    if let Some(parent) = target_dir.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = fs::create_dir_all(parent)
    {
        return fail(err.to_string());
    }
    if let Err(err) = fs::create_dir(target_dir) {
        return fail(err.to_string());
    }
    if let Err(err) = crate::sandbox::build_sandbox_pack(target_dir) {
        let _ = fs::remove_dir_all(target_dir);
        return fail(err.to_string());
    }
    let manifest = json!({
        "schema_version": 1,
        "id": id.as_str(),
        "name": name,
        "version": "0.1.0",
        "kind": "total_conversion",
        "game": { "psiv": {} }
    });
    let mut text = match serde_json::to_string_pretty(&manifest) {
        Ok(t) => t,
        Err(err) => return fail(err.to_string()),
    };
    text.push('\n');
    if let Err(err) = fs::write(target_dir.join(MOD_MANIFEST_FILE), text.as_bytes()) {
        return fail(err.to_string());
    }
    if let Some(rel) = schemas_rel_path {
        let vscode_dir = target_dir.join(".vscode");
        if let Err(err) = fs::create_dir_all(&vscode_dir) {
            return fail(err.to_string());
        }
        let settings = vscode_schema_settings(rel, &editor_schema_mappings());
        if let Err(err) = fs::write(vscode_dir.join("settings.json"), settings.as_bytes()) {
            return fail(err.to_string());
        }
    }
    let mut files = Vec::new();
    if let Err(err) = collect_relative_files(target_dir, target_dir, &mut files) {
        return fail(err.to_string());
    }
    files.sort();
    PsivScaffoldReport {
        ok: true,
        path: target_dir.display().to_string(),
        id: id.as_str().to_owned(),
        files,
        error: None,
    }
}

fn collect_relative_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            collect_relative_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push(rel);
        }
    }
    Ok(())
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}
