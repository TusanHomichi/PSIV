//! Mod-authored scene programs: each active pack's `scenes/*.script` and
//! `scenes/*.json` (an overlay's extra directory, or a root pack's `scenes/`),
//! classified and resolved through [`kit_pack::Content::classify_semantic_resources`].
//!
//! Two unordered overlays defining the same `event_id` with different programs
//! are refused as an unordered semantic conflict; ordered overlays
//! (`requires` / `load_after` / `load_before`) override intentionally and
//! identical compiled programs classify as redundant.
//!
//! A `.script` whose only errors are symbolic ids (`scene.invalid_integer`)
//! waits until the pack's tables load, keeping its true load-order layer index
//! so deferred compilation never distorts precedence or hides conflicts.

use super::{MOD_SCENES_DIR, ModError};
use crate::diagnostics::SourceSpan;
use crate::scene_script::{
    SceneSymbolTable, parse_scene_script_spanned, parse_scene_script_spanned_with_symbols,
};
use crate::{BattleFiles, DataSceneProgram, GameData};
use kit_diag::SourceMap;
use kit_pack::{Content, KitPackError, KitPackErrorKind, SemanticClaim};
use std::collections::BTreeMap;

/// A compiled scene paired with its true load-order layer (`0` = root).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompiledScene {
    layer: usize,
    mod_id: String,
    label: String,
    raw: String,
    program: DataSceneProgram,
    spans: Option<Vec<Option<SourceSpan>>>,
}

/// A `.script` that names pack symbols, compiled once the pack loads.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingScene {
    layer: usize,
    mod_id: String,
    label: String,
    raw: String,
}

/// Every active scene with where it came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ModScenes {
    pub(super) programs: BTreeMap<u16, DataSceneProgram>,
    pub(super) spans: BTreeMap<u16, Vec<Option<SourceSpan>>>,
    pub(super) sources: BTreeMap<u16, (String, String)>,
    pub(super) raw: BTreeMap<u16, String>,
    compiled: Vec<CompiledScene>,
    pending: Vec<PendingScene>,
}

impl ModScenes {
    /// Adds one pack's scene files (`(path in pack, text)`, sorted) at its
    /// load-order `layer` (`0` is the root; overlays are `1..`).
    pub(super) fn add_pack(
        &mut self,
        layer: usize,
        mod_id: &str,
        files: Vec<(String, String)>,
    ) -> Result<(), ModError> {
        for (label, raw) in files {
            let (program, spans) = if label.ends_with(".script") {
                let (spanned, report) = parse_scene_script_spanned(&raw, &label);
                if report.has_errors() {
                    if report.errors().all(|d| d.code == "scene.invalid_integer") {
                        self.pending.push(PendingScene {
                            layer,
                            mod_id: mod_id.to_owned(),
                            label,
                            raw,
                        });
                        continue;
                    }
                    return Err(ModError::new(
                        mod_id,
                        &label,
                        report.format_with_source(Some(&raw)),
                    ));
                }
                let spanned = spanned.expect("error-free spanned parse yields program");
                (spanned.program, Some(spanned.op_spans))
            } else if label.ends_with(".json") {
                let program = DataSceneProgram::from_json(&raw)
                    .map_err(|err| ModError::new(mod_id, &label, err.to_string()))?;
                (program, None)
            } else {
                return Err(ModError::new(
                    mod_id,
                    label,
                    format!("files in `{MOD_SCENES_DIR}/` must end in `.script` or `.json`"),
                ));
            };
            self.compiled.push(CompiledScene {
                layer,
                mod_id: mod_id.to_owned(),
                label,
                raw,
                program,
                spans,
            });
        }
        Ok(())
    }

    /// Whether symbolic scripts wait for the pack's tables.
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Compiles the scripts that name pack symbols, preserving each script's
    /// true load-order layer index.
    pub(super) fn compile_pending(
        &mut self,
        game_data: &GameData,
        battle_files: Option<&BattleFiles>,
    ) -> Result<(), ModError> {
        let symbols = SceneSymbolTable::from_pack(game_data, battle_files);
        for script in std::mem::take(&mut self.pending) {
            let (spanned, report) =
                parse_scene_script_spanned_with_symbols(&script.raw, &script.label, Some(&symbols));
            if report.has_errors() {
                return Err(ModError::new(
                    &script.mod_id,
                    &script.label,
                    report.format_with_source(Some(&script.raw)),
                ));
            }
            let spanned = spanned.expect("error-free spanned parse yields program");
            self.compiled.push(CompiledScene {
                layer: script.layer,
                mod_id: script.mod_id,
                label: script.label,
                raw: script.raw,
                program: spanned.program,
                spans: Some(spanned.op_spans),
            });
        }
        Ok(())
    }

    /// Classifies all compiled scenes through
    /// [`Content::classify_semantic_resources`] in true load-order layer order
    /// and materializes the winning scene for each `event_id`.
    pub(super) fn resolve(
        &mut self,
        content: &Content,
        sources: &SourceMap,
    ) -> Result<(), ModError> {
        let mut claims = Vec::with_capacity(self.compiled.len());
        for entry in &self.compiled {
            let canonical = serde_json::to_vec(&entry.program).map_err(|err| {
                ModError::new(
                    &entry.mod_id,
                    &entry.label,
                    format!("could not hash scene program: {err}"),
                )
            })?;
            claims.push(SemanticClaim::from_bytes(
                format!("scene:0x{:04X}", entry.program.event_id),
                entry.layer,
                entry.label.clone(),
                &canonical,
            ));
        }
        let resolution = content.classify_semantic_resources(&claims);
        if let Some(first) = resolution.errors.first() {
            return Err(semantic_error(first, &resolution.errors, sources));
        }

        self.programs.clear();
        self.spans.clear();
        self.sources.clear();
        self.raw.clear();
        for winner in resolution.winners.values() {
            let entry = &self.compiled[winner.claim_index];
            let event_id = entry.program.event_id;
            self.programs.insert(event_id, entry.program.clone());
            if let Some(spans) = &entry.spans {
                self.spans.insert(event_id, spans.clone());
            }
            self.sources
                .insert(event_id, (entry.mod_id.clone(), entry.label.clone()));
            self.raw.insert(event_id, entry.raw.clone());
        }
        Ok(())
    }
}

fn semantic_error(first: &KitPackError, all: &[KitPackError], sources: &SourceMap) -> ModError {
    let (mod_id, file) = match first.kind.as_ref() {
        KitPackErrorKind::SemanticConflict(c) => (c.later.as_str(), c.later_source.as_str()),
        KitPackErrorKind::SemanticDuplicate(d) => (d.pack.as_str(), d.later_source.as_str()),
        _ => {
            let base = ModError::from_kit(first, "mods", sources);
            if all.len() == 1 {
                return base;
            }
            let report = kit_pack::Report {
                errors: all.to_vec(),
            };
            return ModError::new(base.mod_id, base.file, report.render(sources).trim_end());
        }
    };
    let detail = if all.len() == 1 {
        first.to_string()
    } else {
        all.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };
    ModError::new(mod_id, file, detail)
}
