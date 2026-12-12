//! Mod-authored scene programs: each active overlay's `scenes/*.script` and
//! `scenes/*.json` (the content spec's extra directory), in load order, the
//! latest pack winning an `event_id`.
//!
//! A `.script` whose only errors are symbolic ids (`scene.invalid_integer`)
//! waits until the pack's tables load, then compiles against their symbols.

use super::{MOD_SCENES_DIR, ModError};
use crate::diagnostics::SourceSpan;
use crate::scene_script::{
    SceneSymbolTable, parse_scene_script_spanned, parse_scene_script_spanned_with_symbols,
};
use crate::{BattleFiles, DataSceneProgram, GameData};
use std::collections::BTreeMap;

/// A `.script` that names pack symbols, compiled once the pack loads.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pending {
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
    pending: Vec<Pending>,
}

impl ModScenes {
    /// Adds one pack's scene files (`(path in pack, text)`, sorted).
    pub(super) fn add_pack(
        &mut self,
        mod_id: &str,
        files: Vec<(String, String)>,
    ) -> Result<(), ModError> {
        let mut seen: BTreeMap<u16, String> = BTreeMap::new();
        for (label, raw) in files {
            let (program, spans) = if label.ends_with(".script") {
                let (spanned, report) = parse_scene_script_spanned(&raw, &label);
                if report.has_errors() {
                    if report.errors().all(|d| d.code == "scene.invalid_integer") {
                        self.pending.push(Pending {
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
            self.insert(mod_id, label, raw, program, spans, &mut seen)?;
        }
        Ok(())
    }

    fn insert(
        &mut self,
        mod_id: &str,
        label: String,
        raw: String,
        program: DataSceneProgram,
        spans: Option<Vec<Option<SourceSpan>>>,
        seen: &mut BTreeMap<u16, String>,
    ) -> Result<(), ModError> {
        let event_id = program.event_id;
        if let Some(previous) = seen.insert(event_id, label.clone()) {
            return Err(ModError::new(
                mod_id,
                label,
                format!(
                    "duplicate scene event_id 0x{event_id:04X} inside the same mod (already defined by `{previous}`)"
                ),
            ));
        }
        self.programs.insert(event_id, program);
        match spans {
            Some(spans) => self.spans.insert(event_id, spans),
            None => self.spans.remove(&event_id),
        };
        self.sources.insert(event_id, (mod_id.to_owned(), label));
        self.raw.insert(event_id, raw);
        Ok(())
    }

    /// Whether symbolic scripts wait for the pack's tables.
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Compiles the scripts that name pack symbols.
    pub(super) fn compile_pending(
        &mut self,
        game_data: &GameData,
        battle_files: Option<&BattleFiles>,
    ) -> Result<(), ModError> {
        let symbols = SceneSymbolTable::from_pack(game_data, battle_files);
        let mut seen: BTreeMap<String, BTreeMap<u16, String>> = BTreeMap::new();
        for (&event_id, (mod_id, file)) in &self.sources {
            seen.entry(mod_id.clone())
                .or_default()
                .insert(event_id, file.clone());
        }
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
            let mod_seen = seen.entry(script.mod_id.clone()).or_default();
            self.insert(
                &script.mod_id,
                script.label,
                script.raw,
                spanned.program,
                Some(spanned.op_spans),
                mod_seen,
            )?;
        }
        Ok(())
    }
}
