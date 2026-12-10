//! PSIV's [`PackHooks`]: the dialogue shorthands, typed table checks, additive
//! maps and map-art reconciliation the `kit_pack` engine calls into.

use super::additive_maps::{claims_new_map, register_additive_mod_map};
use super::dialogue_patch::{
    apply_dialogue_shorthand, expand_new_dialogue_entry, is_dialogue_entry, is_tree_dialogue_entry,
    synthesize_dialogue_shorthand, synthesize_new_dialogue_entry,
};
use super::map_art::strip_reconciled_map_update_removals;
use super::schema_check;
use super::schema_gen::{dialogue_lines_schema, inject_dialogue_shorthands};
use kit_pack::{
    AddedRecord, IgnoredFields, ModError, NewFile, NewFileLayer, PackHooks, ShorthandSite,
    format_path,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Path of the dialogue tree table.
const TREES: &str = "dialogue/trees.json";

/// Patch keys the dialogue shorthands consume.
const SHORTHAND_KEYS: &[&str] = &["replace", "lines", "keep_portrait"];

/// Stored dialogue entry keys a shorthand stands for.
const SYNTHESIZED_KEYS: &[&str] = &["segments", "pages", "text"];

/// PSIV's hooks into the mod engine.
pub(crate) struct PsivHooks;

/// Whether `table_path` in `rel_file` is the per-tree dialogue entry table.
fn is_tree_entry_table(rel_file: &str, table_path: &[&str]) -> bool {
    rel_file == TREES && table_path == ["trees", "*", "entries"]
}

impl PackHooks for PsivHooks {
    fn table_fields(&self, rel_file: &str, value: &Value) -> Option<IgnoredFields> {
        schema_check::collect_ignored_for_file(rel_file, value)
    }

    fn flattened_keys(&self, rel_file: &str, value: &Value) -> BTreeSet<String> {
        schema_check::collect_flatten_keys(rel_file, value)
    }

    fn defers_value_errors(&self, rel_file: &str) -> bool {
        // Files reloaded by GameData::load / BattleFiles::load (e.g. battle/enemies.json)
        // defer non-unknown-field value/range errors (like hp = 70000) to those loaders so
        // they report full pack file context; files outside GameData/BattleFiles fail closed
        // immediately here as well as in PackOverlay's explicit loaders.
        !matches!(
            rel_file,
            crate::battle::COMMAND_UI_ART_PATH
                | crate::battle::DAMAGE_DIGIT_ART_PATH
                | "battle/art/enemies.json"
                | "battle/art/characters.json"
                | "battle/art/enemy_overlays.json"
                | "battle/art/enemy_attacks.json"
        )
    }

    fn is_table(&self, rel_file: &str) -> bool {
        schema_check::is_patchable_table(rel_file)
    }

    fn validate_added_record(&self, added: AddedRecord<'_>) -> Result<(), String> {
        schema_check::validate_added_record(
            added.rel_file,
            added.table_path,
            added.table_label,
            added.key_field,
            added.id_key,
            added.record,
        )
    }

    fn expand_added_record(&self, added: AddedRecord<'_>) -> Result<Option<Value>, String> {
        if !is_tree_entry_table(added.rel_file, added.table_path) {
            return Ok(None);
        }
        expand_new_dialogue_entry(added.record, added.table_label, added.id_key).map(Some)
    }

    fn export_added_record(
        &self,
        rel_file: &str,
        table_path: &[&str],
        record: &Map<String, Value>,
    ) -> Option<Value> {
        is_tree_entry_table(rel_file, table_path).then(|| synthesize_new_dialogue_entry(record))
    }

    fn apply_shorthand(
        &self,
        at: ShorthandSite<'_>,
        base: &mut Map<String, Value>,
        patch: &Map<String, Value>,
    ) -> Result<Option<&'static [&'static str]>, String> {
        if !is_dialogue_entry(at.rel_file, at.schema_path) {
            return Ok(None);
        }
        if patch.contains_key("keep_portrait") && !patch.contains_key("lines") {
            return Err(format!(
                "{}: `keep_portrait` is only valid alongside `lines`",
                format_path(at.display_path, "keep_portrait")
            ));
        }
        if !patch.contains_key("replace") && !patch.contains_key("lines") {
            return Ok(None);
        }
        apply_dialogue_shorthand(base, patch)?;
        Ok(Some(SHORTHAND_KEYS))
    }

    fn diff_shorthand(
        &self,
        rel_file: &str,
        schema_path: &[&str],
        base: &Map<String, Value>,
        edited: &Map<String, Value>,
    ) -> Option<(Map<String, Value>, &'static [&'static str])> {
        if !is_dialogue_entry(rel_file, schema_path) {
            return None;
        }
        synthesize_dialogue_shorthand(base, edited).map(|shorthand| (shorthand, SYNTHESIZED_KEYS))
    }

    fn claims_new_file(
        &self,
        rel_file: &str,
        layer: NewFileLayer,
        patched: &BTreeMap<String, Value>,
    ) -> bool {
        claims_new_map(rel_file, layer, patched)
    }

    fn register_new_file(&self, new_file: NewFile<'_>) -> Result<(), ModError> {
        register_additive_mod_map(new_file)
    }

    fn tidy_exported_patch(
        &self,
        rel_file: &str,
        base: &Value,
        patch: &mut Value,
        changed_assets: &BTreeSet<String>,
    ) -> bool {
        strip_reconciled_map_update_removals(rel_file, base, patch, changed_assets)
    }

    fn extend_patch_schema(
        &self,
        rel_file: &str,
        path: &[&str],
        props: &mut Map<String, Value>,
        object: &mut Map<String, Value>,
    ) {
        if is_dialogue_entry(rel_file, path) {
            inject_dialogue_shorthands(props, object);
        }
    }

    fn adjust_new_record_schema(
        &self,
        rel_file: &str,
        record_path: &[&str],
        key_field: &str,
        mut complete: Value,
    ) -> Value {
        if rel_file == "battle/formations.json"
            && let Some(props) = complete
                .as_object_mut()
                .and_then(|obj| obj.get_mut("properties"))
                .and_then(Value::as_object_mut)
        {
            if key_field == "id" {
                props.remove("event_battle_index");
            } else if key_field == "event_battle_index" {
                props.remove("id");
            }
            if let Some(enemies) = props.get_mut("enemies").and_then(Value::as_object_mut) {
                enemies.insert("minItems".to_owned(), json!(1));
            }
        }

        if is_tree_dialogue_entry(rel_file, record_path) {
            let id_schema = complete
                .as_object()
                .and_then(|o| o.get("properties"))
                .and_then(Value::as_object)
                .and_then(|p| p.get("id"))
                .cloned()
                .unwrap_or_else(|| json!({"type": "integer", "minimum": 0, "maximum": 65535}));
            let shorthand = json!({
                "type": "object",
                "description": "Concise new dialogue entry using `lines` shorthand (automatically expanded into `segments`, `pages`, and `text`).",
                "required": ["id", "lines"],
                "additionalProperties": false,
                "properties": {
                    "id": id_schema,
                    "lines": dialogue_lines_schema()
                }
            });
            return json!({
                "description": "Complete new dialogue entry (either full `text`/`segments`/`pages` record or concise `lines` shorthand).",
                "oneOf": [complete, shorthand]
            });
        }
        complete
    }
}
