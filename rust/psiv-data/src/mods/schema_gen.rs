//! Single-owner JSON Schema (Draft 2020-12) generation from `psiv-data` types (#790).
//!
//! Every schema published under `docs/schemas/` is derived directly from
//! `psiv-data`'s Rust types via `schemars`, paired with [`super::tables::KEYED_ARRAYS`]
//! and [`super::schema_check::for_each_patchable_table`] so adding or renaming a
//! field in Rust automatically updates the published schema and fails the CI
//! sync guard until regenerated with `psiv-pack mod schema docs/schemas`.

use super::compat::{
    MAX_SUPPORTED_MOD_FORMAT_VERSION, MAX_SUPPORTED_PACK_FORMAT_VERSION,
    MIN_SUPPORTED_MOD_FORMAT_VERSION, MIN_SUPPORTED_PACK_FORMAT_VERSION, MOD_FORMAT_VERSION,
};
use super::schema_check::for_each_patchable_table;
use super::{ModManifest, mod_engine};
use crate::dialogue::DIALOGUE_FORMAT_VERSION;
use crate::manifest::PACK_FORMAT_VERSION;
use crate::settings::{
    DEADZONE_PCT_RANGE, KNOWN_INPUT_ACTIONS, MIN_SUPPORTED_SETTINGS_FORMAT_VERSION,
    MONITOR_INDEX_RANGE, PERCENT_RANGE, PlayerSettings, SETTINGS_FORMAT_VERSION,
    SETTINGS_SCHEMA_FILE, TURBO_MULTIPLIER_RANGE, UI_SCALE_PCT_VALUES, WINDOW_SCALE_RANGE,
};
use crate::sound::SOUND_FORMAT_VERSION;
use crate::sound_test::SOUND_TEST_VERSION;
use kit_pack::schema::{
    DRAFT_2020_12, attach_defs, canonicalize_json, extract_defs, format_schema, is_null_schema,
    transform_complete, transform_sparse,
};
use kit_pack::{
    MOD_PROFILE_FORMAT_VERSION, ModError, ModProfile, WINDOWS_RESERVED_NAMES, walk_files_rel,
};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::RangeInclusive;
use std::path::Path;

/// Relative filename of the published `mod.json` JSON Schema.
pub const MOD_SCHEMA_FILE: &str = "mod.schema.json";

/// Relative filename of the published `mod_profile.json` JSON Schema.
pub const MOD_PROFILE_SCHEMA_FILE: &str = "mod_profile.schema.json";

/// Relative filename of the published `scenes/*.json` JSON Schema.
pub const SCENE_SCHEMA_FILE: &str = "scene.schema.json";

/// Generates every deterministic JSON Schema document (relative path -> pretty
/// JSON string ending with `\n`) directly from `psiv-data`'s Rust types.
#[must_use]
pub fn generate_mod_schemas() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    out.insert(
        MOD_SCHEMA_FILE.to_owned(),
        format_schema(&build_mod_manifest_schema()),
    );
    out.insert(
        MOD_PROFILE_SCHEMA_FILE.to_owned(),
        format_schema(&build_mod_profile_schema()),
    );
    out.insert(
        SETTINGS_SCHEMA_FILE.to_owned(),
        format_schema(&build_settings_schema()),
    );
    out.insert(
        SCENE_SCHEMA_FILE.to_owned(),
        format_schema(&build_scene_schema()),
    );

    macro_rules! emit_tables {
        (
            exact: [ $( ($pack:literal, $schema:literal, $ty:ty) ),+ $(,)? ],
            maps: ($map_sample:literal, $map_schema:literal, $map_ty:ty),
            sprites: ($sprite_sample:literal, $sprite_schema:literal, $sprite_ty:ty),
        ) => {
            $(
                out.insert(
                    $schema.to_owned(),
                    format_schema(&build_patch_schema::<$ty>($pack, $pack)),
                );
            )+
            out.insert(
                $map_schema.to_owned(),
                format_schema(&build_patch_schema::<$map_ty>(
                    $map_sample,
                    "maps/<id>_<symbol>.json",
                )),
            );
            out.insert(
                $sprite_schema.to_owned(),
                format_schema(&build_patch_schema::<$sprite_ty>(
                    $sprite_sample,
                    "sprites/<sheet>.json",
                )),
            );
        };
    }
    for_each_patchable_table!(emit_tables);

    out
}

/// Writes all generated JSON Schema documents under `out_dir`, removing any
/// stale `.schema.json` files left over from removed or renamed tables.
pub fn write_mod_schemas(out_dir: &Path) -> Result<Vec<String>, ModError> {
    let schemas = generate_mod_schemas();
    fs::create_dir_all(out_dir).map_err(|error| {
        ModError::new(
            "schema",
            out_dir.display().to_string(),
            format!("could not create schema directory: {error}"),
        )
    })?;

    let existing = walk_files_rel(out_dir, "schema", "schema directory", |rel| {
        rel.ends_with(".schema.json")
    })?;
    for rel in existing {
        if !schemas.contains_key(&rel) {
            let stale = out_dir.join(&rel);
            fs::remove_file(&stale).map_err(|error| {
                ModError::new(
                    "schema",
                    rel,
                    format!("could not remove stale schema file: {error}"),
                )
            })?;
        }
    }

    let mut written = Vec::with_capacity(schemas.len());
    for (rel, body) in &schemas {
        let target = out_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                ModError::new("schema", rel, format!("could not create dir: {error}"))
            })?;
        }
        fs::write(&target, body).map_err(|error| {
            ModError::new("schema", rel, format!("could not write schema: {error}"))
        })?;
        written.push(rel.clone());
    }
    Ok(written)
}

/// Verifies that `dir` contains the exact generated JSON Schema files with zero
/// missing, drifted, or stale `.schema.json` files.
pub fn check_mod_schemas(dir: &Path) -> Result<(), Vec<String>> {
    let expected = generate_mod_schemas();
    let mut problems = Vec::new();
    if !dir.is_dir() {
        return Err(vec![format!(
            "schema directory `{}` does not exist (regenerate with `psiv-pack mod schema docs/schemas`)",
            dir.display()
        )]);
    }

    for (rel, expected_body) in &expected {
        let path = dir.join(rel);
        match fs::read_to_string(&path) {
            Ok(actual) => {
                if actual != *expected_body {
                    problems.push(format!(
                        "out-of-sync schema `{rel}` (regenerate with `psiv-pack mod schema docs/schemas`)"
                    ));
                }
            }
            Err(_) => {
                problems.push(format!(
                    "missing schema `{rel}` (regenerate with `psiv-pack mod schema docs/schemas`)"
                ));
            }
        }
    }

    match walk_files_rel(dir, "schema", "schema directory", |rel| {
        rel.ends_with(".schema.json")
    }) {
        Ok(existing) => {
            for rel in existing {
                if !expected.contains_key(&rel) {
                    problems.push(format!(
                        "stale schema `{rel}` has no owning psiv-data type (remove or regenerate with `psiv-pack mod schema docs/schemas`)"
                    ));
                }
            }
        }
        Err(error) => problems.push(error.to_string()),
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

fn raw_schema_value<T: JsonSchema>() -> Value {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let root = generator.into_root_schema_for::<T>();
    serde_json::to_value(&root).expect("schemars Schema must serialize to JSON")
}

fn build_mod_manifest_schema() -> Value {
    let mut root = raw_schema_value::<ModManifest>();
    let obj = root
        .as_object_mut()
        .expect("ModManifest schema must be an object");
    obj.insert("$schema".to_owned(), json!(DRAFT_2020_12));
    obj.insert("title".to_owned(), json!("PSIV Mod Manifest (mod.json)"));
    obj.insert(
        "description".to_owned(),
        json!(
            "Schema for `<mod-dir>/mod.json`, generated directly from `psiv_data::mods::ModManifest`."
        ),
    );
    obj.insert("additionalProperties".to_owned(), json!(false));

    if let Some(props) = obj.get_mut("properties").and_then(Value::as_object_mut) {
        if let Some(fv) = props
            .get_mut("format_version")
            .and_then(Value::as_object_mut)
        {
            fv.insert(
                "minimum".to_owned(),
                json!(MIN_SUPPORTED_MOD_FORMAT_VERSION),
            );
            fv.insert(
                "maximum".to_owned(),
                json!(MAX_SUPPORTED_MOD_FORMAT_VERSION),
            );
            fv.insert("default".to_owned(), json!(MOD_FORMAT_VERSION));
        }
        if let Some(pfv) = props
            .get_mut("pack_format_version")
            .and_then(Value::as_object_mut)
        {
            pfv.insert(
                "minimum".to_owned(),
                json!(MIN_SUPPORTED_PACK_FORMAT_VERSION),
            );
            pfv.insert(
                "maximum".to_owned(),
                json!(MAX_SUPPORTED_PACK_FORMAT_VERSION),
            );
            pfv.insert("default".to_owned(), json!(PACK_FORMAT_VERSION));
        }
        if let Some(id) = props.get_mut("id").and_then(Value::as_object_mut) {
            id.insert("minLength".to_owned(), json!(1));
            id.insert("maxLength".to_owned(), json!(64));
            id.insert("pattern".to_owned(), json!("^[a-z0-9_-]+$"));
            id.insert("not".to_owned(), json!({ "enum": WINDOWS_RESERVED_NAMES }));
        }
        for non_blank in ["name", "version"] {
            if let Some(field) = props.get_mut(non_blank).and_then(Value::as_object_mut) {
                field.insert("minLength".to_owned(), json!(1));
                field.insert("pattern".to_owned(), json!("\\S"));
            }
        }
        if let Some(deps) = props.get_mut("dependencies").and_then(Value::as_object_mut)
            && let Some(items) = deps.get_mut("items").and_then(Value::as_object_mut)
        {
            items.insert("minLength".to_owned(), json!(1));
            items.insert("maxLength".to_owned(), json!(64));
            items.insert("pattern".to_owned(), json!("^[a-z0-9_-]+$"));
            items.insert("not".to_owned(), json!({ "enum": WINDOWS_RESERVED_NAMES }));
        }
    }
    canonicalize_json(root)
}

fn build_complete_schema<T: JsonSchema>(
    title: &str,
    description: &str,
    customize: impl FnOnce(&mut Map<String, Value>, &mut BTreeMap<String, Value>),
) -> Value {
    let mut root = raw_schema_value::<T>();
    let raw_defs = extract_defs(&mut root);
    let mut out_defs = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut transformed = transform_complete(&root, &raw_defs, &mut out_defs, &mut visited);
    let obj = transformed
        .as_object_mut()
        .expect("root schema must be an object");
    customize(obj, &mut out_defs);
    obj.insert("$schema".to_owned(), json!(DRAFT_2020_12));
    obj.insert("title".to_owned(), json!(title));
    obj.insert("description".to_owned(), json!(description));
    attach_defs(obj, out_defs);
    canonicalize_json(transformed)
}

fn build_settings_schema() -> Value {
    build_complete_schema::<PlayerSettings>(
        "PSIV Player Settings (settings.json)",
        "Schema for `settings.json`, generated directly from `psiv_data::PlayerSettings`.",
        |obj, out_defs| {
            if let Some(fv) = obj
                .get_mut("properties")
                .and_then(Value::as_object_mut)
                .and_then(|props| props.get_mut("format_version"))
                .and_then(Value::as_object_mut)
            {
                fv.insert(
                    "minimum".to_owned(),
                    json!(MIN_SUPPORTED_SETTINGS_FORMAT_VERSION),
                );
                fv.insert("maximum".to_owned(), json!(SETTINGS_FORMAT_VERSION));
                fv.insert("default".to_owned(), json!(SETTINGS_FORMAT_VERSION));
            }
            if let Some(props) = out_defs
                .get_mut("GraphicsSettings")
                .and_then(Value::as_object_mut)
                .and_then(|g| g.get_mut("properties"))
                .and_then(Value::as_object_mut)
            {
                for pct in ["scanline_strength_pct", "curvature_pct", "vignette_pct"] {
                    set_u8_range(props, pct, PERCENT_RANGE);
                }
                set_u8_range(props, "window_scale", WINDOW_SCALE_RANGE);
                set_optional_u8_range(props, "monitor_index", MONITOR_INDEX_RANGE);
                set_u8_range(props, "ui_scale_pct", 100..=150);
                if let Some(u) = props.get_mut("ui_scale_pct").and_then(Value::as_object_mut) {
                    u.insert("enum".to_owned(), json!(UI_SCALE_PCT_VALUES));
                }
            }
            if let Some(props) = out_defs
                .get_mut("AudioSettings")
                .and_then(Value::as_object_mut)
                .and_then(|a| a.get_mut("properties"))
                .and_then(Value::as_object_mut)
            {
                for pct in ["master_pct", "fm_pct", "psg_pct", "bgm_pct", "sfx_pct"] {
                    set_u8_range(props, pct, PERCENT_RANGE);
                }
            }
            if let Some(props) = out_defs
                .get_mut("GameplaySettings")
                .and_then(Value::as_object_mut)
                .and_then(|g| g.get_mut("properties"))
                .and_then(Value::as_object_mut)
            {
                set_u8_range(props, "turbo_multiplier", TURBO_MULTIPLIER_RANGE);
            }
            if let Some(props) = out_defs
                .get_mut("InputSettings")
                .and_then(Value::as_object_mut)
                .and_then(|i| i.get_mut("properties"))
                .and_then(Value::as_object_mut)
            {
                set_u8_range(props, "deadzone_pct", DEADZONE_PCT_RANGE);
                if let Some(bindings) = props.get_mut("bindings").and_then(Value::as_object_mut) {
                    bindings.insert(
                        "propertyNames".to_owned(),
                        json!({ "enum": KNOWN_INPUT_ACTIONS }),
                    );
                }
            }
        },
    )
}

fn set_u8_range(props: &mut Map<String, Value>, field: &str, range: RangeInclusive<u8>) {
    if let Some(obj) = props.get_mut(field).and_then(Value::as_object_mut) {
        obj.insert("minimum".to_owned(), json!(range.start()));
        obj.insert("maximum".to_owned(), json!(range.end()));
    }
}

fn set_optional_u8_range(props: &mut Map<String, Value>, field: &str, range: RangeInclusive<u8>) {
    let Some(obj) = props.get_mut(field).and_then(Value::as_object_mut) else {
        return;
    };
    if obj.contains_key("type") {
        obj.insert("minimum".to_owned(), json!(range.start()));
        obj.insert("maximum".to_owned(), json!(range.end()));
        return;
    }
    if let Some(any_of) = obj.get_mut("anyOf").and_then(Value::as_array_mut) {
        for branch in any_of {
            if !is_null_schema(branch)
                && let Some(branch_obj) = branch.as_object_mut()
            {
                branch_obj.insert("minimum".to_owned(), json!(range.start()));
                branch_obj.insert("maximum".to_owned(), json!(range.end()));
            }
        }
    }
}

fn build_mod_profile_schema() -> Value {
    build_complete_schema::<ModProfile>(
        "PSIV Save Mod Profile (mod_profile.json)",
        "Schema for `saves/mods/<profile>/mod_profile.json`, generated directly from `psiv_data::mods::ModProfile`.",
        |obj, _| {
            if let Some(fv) = obj
                .get_mut("properties")
                .and_then(Value::as_object_mut)
                .and_then(|props| props.get_mut("format_version"))
                .and_then(Value::as_object_mut)
            {
                fv.insert("const".to_owned(), json!(MOD_PROFILE_FORMAT_VERSION));
            }
        },
    )
}

fn build_scene_schema() -> Value {
    build_complete_schema::<crate::DataSceneProgram>(
        "PSIV Mod Scene Program (scenes/*.json)",
        "Schema for `<mod-dir>/scenes/*.json`, generated directly from `psiv_data::DataSceneProgram`.",
        |obj, _| {
            if let Some(props) = obj.get_mut("properties").and_then(Value::as_object_mut) {
                if let Some(fv) = props
                    .get_mut("format_version")
                    .and_then(Value::as_object_mut)
                {
                    fv.insert("const".to_owned(), json!(crate::DATA_SCENE_FORMAT_VERSION));
                }
                if let Some(name) = props.get_mut("name").and_then(Value::as_object_mut) {
                    name.insert("minLength".to_owned(), json!(1));
                    name.insert("pattern".to_owned(), json!("\\S"));
                }
            }
        },
    )
}

fn build_patch_schema<T: JsonSchema>(sample_rel_file: &str, display_target: &str) -> Value {
    let mut root = raw_schema_value::<T>();
    let raw_defs = extract_defs(&mut root);
    let mut out_defs = BTreeMap::new();
    let mut visited = BTreeSet::new();

    let mut path = Vec::new();
    let mut transformed = transform_sparse(
        mod_engine(),
        &root,
        sample_rel_file,
        &mut path,
        &raw_defs,
        &mut out_defs,
        &mut visited,
    );

    let obj = transformed
        .as_object_mut()
        .expect("patch root schema must be an object");
    obj.insert("$schema".to_owned(), json!(DRAFT_2020_12));
    obj.insert(
        "title".to_owned(),
        json!(format!("PSIV Mod Patch Schema ({display_target})")),
    );
    obj.insert(
        "description".to_owned(),
        json!(format!(
            "Sparse JSON patch schema for `patches/{display_target}`, generated from `psiv-data` Rust types with strict unknown-field rejection (`additionalProperties: false`)."
        )),
    );
    if let Some(props) = obj.get_mut("properties").and_then(Value::as_object_mut)
        && let Some(fv) = props
            .get_mut("format_version")
            .and_then(Value::as_object_mut)
    {
        let expected = expected_table_format_version(sample_rel_file).unwrap_or_else(|| {
            panic!(
                "patchable table `{sample_rel_file}` has `format_version` without a loader-pinned constant"
            )
        });
        fv.insert("const".to_owned(), json!(expected));
    }
    attach_defs(obj, out_defs);
    canonicalize_json(transformed)
}

fn expected_table_format_version(sample_rel_file: &str) -> Option<u32> {
    match sample_rel_file {
        "battle/enemies.json"
        | "battle/equipment.json"
        | "battle/characters.json"
        | "battle/abilities.json"
        | "battle/formations.json"
        | "battle/levels.json"
        | "battle/enemy_animations.json"
        | "battle/art/backgrounds.json"
        | "battle/art/command_ui.json"
        | "battle/art/damage_digits.json"
        | "battle/art/fusion.json"
        | "game_start.json" => Some(PACK_FORMAT_VERSION),
        "dialogue/trees.json"
        | "dialogue/font.json"
        | "dialogue/portraits.json"
        | "dialogue/window.json" => Some(DIALOGUE_FORMAT_VERSION),
        "sound/index.json" | "sound/driver.json" | "sound/music.json" | "sound/sfx.json" => {
            Some(SOUND_FORMAT_VERSION)
        }
        "title/sound_test.json" => Some(SOUND_TEST_VERSION),
        "guild/guild.json" | "fifth/fifth.json" | "ship_menu/ship_menu.json" => Some(1),
        "travel.json" => Some(crate::TRAVEL_FORMAT_VERSION),
        file if file.starts_with("maps/") && file.ends_with(".json") => Some(PACK_FORMAT_VERSION),
        file if file.starts_with("sprites/") && file.ends_with(".json") => {
            Some(PACK_FORMAT_VERSION)
        }
        _ => None,
    }
}

pub(super) fn dialogue_lines_schema() -> Value {
    json!({
        "description": "Dialogue lines shorthand: a single page of lines (`[\"Line 1\", \"Line 2\"]`) or multiple pages (`[[\"P1 L1\", \"P1 L2\"], [\"P2\"]]`).",
        "oneOf": [
            {
                "type": "array",
                "minItems": 1,
                "items": { "type": "string" }
            },
            {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string" }
                }
            }
        ]
    })
}

pub(super) fn inject_dialogue_shorthands(
    props: &mut Map<String, Value>,
    entry_obj: &mut Map<String, Value>,
) {
    props.insert(
        "replace".to_owned(),
        json!({
            "type": "array",
            "description": "Dialogue patch shorthand: list of [old, new] substring replacements applied across segments, pages, and text in lockstep.",
            "items": {
                "type": "array",
                "prefixItems": [
                    { "type": "string", "minLength": 1 },
                    { "type": "string" }
                ],
                "minItems": 2,
                "maxItems": 2,
                "items": false
            }
        }),
    );
    props.insert("lines".to_owned(), dialogue_lines_schema());
    props.insert(
        "keep_portrait".to_owned(),
        json!({
            "type": "boolean",
            "default": true,
            "description": "Valid only alongside `lines`: whether to keep the entry's leading portrait control code."
        }),
    );
    entry_obj.insert(
        "dependentRequired".to_owned(),
        json!({
            "keep_portrait": ["lines"]
        }),
    );
    entry_obj.insert(
        "not".to_owned(),
        json!({ "required": ["replace", "lines"] }),
    );
}
