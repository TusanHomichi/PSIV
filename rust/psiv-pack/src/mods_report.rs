//! Unified `kit-ui::cli` mod inspection, validation, and scaffolding built on
//! PSIV's full mount + rules + `kit-wasm` + presentation + optional backend
//! shader validator pipeline.

use kit_pack::LoadOptions;
use kit_pack::compose::Provenance;
use kit_pack::resolver::ModInfo;
use kit_pack::{PackCatalog, PackId, PackKind, ScanPath};
use kit_ui::cli::{
    InvalidPackSummary, ModInspectReport, ModValidateReport, ScaffoldOptions, inspect_catalog,
    scaffold_mod_dir, validate_catalog,
};
use psiv_data::ModSettings;
use psiv_data::mods::schema_gen::editor_schema_mappings;
use psiv_data::mods::spec::content_spec;
use psiv_data::mods::{
    ModCatalog, ModError, PRESENTATION, PsivExt, SLOT_BATTLE_OVERLAY, SLOT_POST_CRT, Selection,
    host_capabilities_set, parse_manifest, plan_problem, root_manifest,
};
use psiv_runtime::PsivModRuntime;
use serde::Serialize;
use std::fmt::Write as _;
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

fn shipped_roots() -> [ModInfo; 2] {
    [PackKind::Base, PackKind::Sandbox].map(|kind| {
        let m = parse_manifest(&root_manifest(kind)).expect("built-in descriptor");
        ModInfo {
            id: m.id,
            version: m.version,
            kind,
            relations: m.relations,
            source: m.name,
        }
    })
}

fn scan_places(selection: &Selection) -> Vec<ScanPath> {
    match selection {
        Selection::Folder(dir) => vec![ScanPath::Folder(dir.clone())],
        Selection::Paths(paths) => paths.iter().cloned().map(ScanPath::Pack).collect(),
    }
}

fn load_options() -> LoadOptions {
    LoadOptions {
        host_caps: host_capabilities_set(),
        provenance: Provenance::On,
        ..LoadOptions::default()
    }
}

/// Inspects a root pack and mod selection (`Folder` or explicit `Paths`),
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
    let reserved = shipped_roots();
    let places = scan_places(selection);
    let options = load_options();

    let mut base = match PackCatalog::<PsivExt>::open_with_fixed_root(root_dir, &places, &[]) {
        Ok(mut kit_cat) => {
            let saved_entries = match selection {
                Selection::Folder(_) => kit_cat
                    .found()
                    .iter()
                    .filter(|f| !f.is_trusted_root())
                    .map(|f| kit_pack::resolver::ModEntry {
                        id: f.pack.manifest.id.clone(),
                        enabled: true,
                    })
                    .collect::<Vec<_>>(),
                Selection::Paths(_) => kit_cat
                    .found()
                    .iter()
                    .filter(|f| !f.is_trusted_root())
                    .map(|f| kit_pack::resolver::ModEntry {
                        id: f.pack.manifest.id.clone(),
                        enabled: true,
                    })
                    .collect::<Vec<_>>(),
            };
            inspect_catalog(
                &mut kit_cat,
                content_spec(),
                &PRESENTATION,
                &reserved,
                None,
                &saved_entries,
                &options,
            )
        }
        Err(err) => ModInspectReport {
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
    };

    let mut wasm_providers = Vec::new();
    let mut active_shaders = Vec::new();
    let mut theme_tokens = 0usize;
    let mut audio_cues = 0usize;
    let mut warnings = Vec::new();

    match ModCatalog::scan(root_dir, selection) {
        Err(err) => {
            base.ready = false;
            push_unique(&mut base.mount_errors, err.to_string());
        }
        Ok(catalog) => {
            if matches!(selection, Selection::Paths(_)) && !catalog.unreadable().is_empty() {
                base.ready = false;
                for bad in catalog.unreadable() {
                    push_unique(&mut base.mount_errors, bad.error.to_string());
                }
            } else {
                let settings = match selection {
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
                };
                let plan = catalog.plan(&settings);
                if let Some(problem) = plan_problem(&plan) {
                    base.ready = false;
                    push_unique(&mut base.mount_errors, problem.to_string());
                } else {
                    match catalog.load_validated(&plan) {
                        Err(err) => {
                            push_unique(&mut base.mount_errors, err.to_string());
                        }
                        Ok((overlay, validated)) => {
                            if let Err(err) =
                                PsivModRuntime::from_compiled_rules(overlay.compiled_rules())
                            {
                                push_unique(&mut base.mount_errors, err);
                            }
                            for (&event_id, program) in overlay.mod_scenes() {
                                if let Err(err) =
                                    psiv_runtime::compile_data_scene(program, &validated.game_data)
                                {
                                    let (mod_id, file) = overlay
                                        .mod_scene_source(event_id)
                                        .unwrap_or(("unknown", "scenes"));
                                    push_unique(
                                        &mut base.mount_errors,
                                        ModError::new(
                                            mod_id,
                                            file,
                                            format!(
                                                "scene 0x{event_id:04X} ({}): {err}",
                                                program.name
                                            ),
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
            }
        }
    }

    PsivModInspectReport {
        base,
        wasm_providers,
        active_shaders,
        theme_tokens,
        audio_cues,
        warnings,
    }
}

/// Strictly validates a root pack and mod selection (`Folder` or explicit
/// `Paths`), running `kit_ui::cli::validate_catalog` plus PSIV's full rules,
/// `kit-wasm`, presentation, scene, and optional backend shader checks.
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
    let reserved = shipped_roots();
    let places = scan_places(selection);
    let options = load_options();

    let mut base = match PackCatalog::<PsivExt>::open_with_fixed_root(root_dir, &places, &[]) {
        Ok(mut kit_cat) => {
            let entries: Vec<kit_pack::resolver::ModEntry> = kit_cat
                .found()
                .iter()
                .filter(|f| !f.is_trusted_root())
                .map(|f| kit_pack::resolver::ModEntry {
                    id: f.pack.manifest.id.clone(),
                    enabled: true,
                })
                .collect();
            validate_catalog(
                &mut kit_cat,
                content_spec(),
                &reserved,
                None,
                &entries,
                &options,
            )
        }
        Err(err) => ModValidateReport {
            ok: false,
            plan_summary: format!("failed to open root `{}`", root_dir.display()),
            load_order: Vec::new(),
            errors: vec![err.to_string()],
        },
    };

    let mut wasm_providers = 0usize;
    let mut scenes_compiled = 0usize;
    let mut warnings = Vec::new();

    match ModCatalog::scan(root_dir, selection) {
        Err(err) => push_unique(&mut base.errors, err.to_string()),
        Ok(catalog) => {
            if matches!(selection, Selection::Paths(_)) && !catalog.unreadable().is_empty() {
                for bad in catalog.unreadable() {
                    push_unique(&mut base.errors, bad.error.to_string());
                }
            } else {
                let settings = match selection {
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
                };
                let plan = catalog.plan(&settings);
                if let Some(problem) = plan_problem(&plan) {
                    push_unique(&mut base.errors, problem.to_string());
                } else {
                    match catalog.load_validated(&plan) {
                        Err(err) => push_unique(&mut base.errors, err.to_string()),
                        Ok((overlay, validated)) => {
                            if let Err(err) =
                                PsivModRuntime::from_compiled_rules(overlay.compiled_rules())
                            {
                                push_unique(&mut base.errors, err);
                            }
                            wasm_providers = overlay.compiled_rules().wasm_providers.len();
                            for (&event_id, program) in overlay.mod_scenes() {
                                match psiv_runtime::compile_data_scene(
                                    program,
                                    &validated.game_data,
                                ) {
                                    Ok(_) => scenes_compiled += 1,
                                    Err(err) => {
                                        let (mod_id, file) = overlay
                                            .mod_scene_source(event_id)
                                            .unwrap_or(("unknown", "scenes"));
                                        push_unique(
                                            &mut base.errors,
                                            ModError::new(
                                                mod_id,
                                                file,
                                                format!(
                                                    "scene 0x{event_id:04X} ({}): {err}",
                                                    program.name
                                                ),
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
            }
        }
    }

    if strict && !warnings.is_empty() {
        for w in &warnings {
            push_unique(&mut base.errors, format!("strict warning: {w}"));
        }
    }
    base.ok = base.errors.is_empty();

    PsivModValidateReport {
        base,
        wasm_providers,
        scenes_compiled,
        warnings,
    }
}

/// Scaffolds a valid starter mod directory using [`kit_ui::cli::scaffold_mod_dir`]
/// wired with PSIV's `"psiv"` game namespace and editor JSON Schema mappings.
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
        name: name.unwrap_or(id).to_owned(),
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

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}
