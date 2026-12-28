//! The JSON Schemas (Draft 2020-12) published under `docs/schemas/`.
//!
//! Every one is generated, never written by hand: `mod.json` and each
//! patch file by the kit from PSIV's type model ([`super::spec`]),
//! `settings.json` by `kit-settings` around [`PlayerSettings`], and the
//! scene and save-profile files from their `psiv-data` types. Changing a
//! type changes its schema, and the freshness check fails until
//! `psiv-pack mod schema docs/schemas` is run again.

use super::ModError;
use super::ext::PsivExt;
use super::mod_state::MOD_STATE_SCHEMA_FILE;
use super::saves::ModProfile;
use super::spec::{AUDIO_CUES, MAPS, RULES, SPRITES, THEMES, content_spec};
use crate::settings::{PlayerSettings, SETTINGS_SCHEMA_FILE};
use kit_pack::PackSource as _;
use kit_pack::schema::{DRAFT_2020_12, manifest_schema};
use kit_pack::ty::{Access, DocSpec, Ty};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// File name of the published `mod.json` schema.
pub const MOD_SCHEMA_FILE: &str = "mod.schema.json";

/// File name of the published `mod_profile.json` schema.
pub const MOD_PROFILE_SCHEMA_FILE: &str = "mod_profile.schema.json";

/// File name of the published `scenes/*.json` schema.
pub const SCENE_SCHEMA_FILE: &str = "scene.schema.json";

/// Directory, under the schema root, of the patch-file schemas.
const PATCHES: &str = "patches";

/// Whether a patch can write anything in `doc` (the build record
/// `manifest.json` is the builder's alone).
fn patchable(doc: &DocSpec) -> bool {
    match &doc.root {
        Ty::Struct(st) => st.fields.values().any(|f| f.access != Access::ReadOnly),
        _ => true,
    }
}

/// Every patchable document: `(path under the schema root, the pack files
/// it describes, as a glob, the document's spec name)`. A family (maps,
/// sprite sheets) has one schema for all its members.
fn patch_targets() -> impl Iterator<Item = (String, String, &'static str)> {
    content_spec()
        .pack()
        .docs
        .iter()
        .filter(|(_, doc)| patchable(doc))
        .map(|(name, _)| {
            let (rel, glob) = match name.as_str() {
                MAPS => ("map", "maps/*.json".to_owned()),
                SPRITES => ("sprite", "sprites/*.json".to_owned()),
                RULES => ("rules", "rules/*.json".to_owned()),
                THEMES => ("themes", "themes/*.json".to_owned()),
                AUDIO_CUES => ("audio_cues", "audio_cues/*.json".to_owned()),
                file => (file.strip_suffix(".json").unwrap_or(file), file.to_owned()),
            };
            (format!("{PATCHES}/{rel}.schema.json"), glob, name.as_str())
        })
}

/// The patch schema, as a path under the schema root, of pack file `rel`.
#[cfg(test)]
pub(crate) fn patch_schema_of(rel: &str) -> Option<String> {
    let path = kit_pack::RelPath::parse(rel).ok()?;
    let name = content_spec().owner(&path)?.spec;
    patch_targets()
        .find(|(_, _, doc)| *doc == name)
        .map(|(schema, _, _)| schema)
}

/// `(schema path, file glob inside a mod folder)` for every published
/// schema an author edits against, `mod.json` first: what `mod init`
/// writes into `.vscode/settings.json`.
#[must_use]
pub fn editor_schema_mappings() -> Vec<(String, String)> {
    let mut out = vec![
        (
            MOD_SCHEMA_FILE.to_owned(),
            format!("/{}", super::MOD_MANIFEST_FILE),
        ),
        (
            SCENE_SCHEMA_FILE.to_owned(),
            format!("/{}/*.json", super::MOD_SCENES_DIR),
        ),
    ];
    out.extend(
        patch_targets().map(|(rel, glob, _)| (rel, format!("/{}/{glob}", super::MOD_PATCHES_DIR))),
    );
    out
}

/// The patch schema of every patchable document, shorthands included, by
/// its path under the schema root.
#[must_use]
pub fn patch_schema_files() -> BTreeMap<String, Value> {
    let caps = BTreeSet::new();
    patch_targets()
        .filter_map(|(rel, glob, name)| {
            let schema = titled(
                content_spec().patch_schema(name, &caps)?,
                &format!("PSIV patch: {glob}"),
                &format!(
                    "`patches/{glob}` in an overlay: a sparse patch the kit composes over the root's `{glob}`."
                ),
            );
            Some((rel, schema))
        })
        .collect()
}

/// Builds the [`kit_pack::schema::SchemaSet`] of every published PSIV schema.
fn mod_schema_set() -> kit_pack::schema::SchemaSet {
    let mut set = kit_pack::schema::SchemaSet::new();
    for (rel, schema) in patch_schema_files() {
        set.insert(rel, schema);
    }
    set.insert(
        MOD_SCHEMA_FILE,
        titled(
            manifest_schema::<PsivExt>(),
            "PSIV mod.json",
            "A pack's descriptor: id, version, kind, relations, and PSIV's `game.psiv` block.",
        ),
    );
    set.insert(
        SETTINGS_SCHEMA_FILE,
        titled(
            kit_settings::settings_schema::<PlayerSettings>(),
            "PSIV settings.json",
            "The player's settings: the mod list and PSIV's own options under `game`.",
        ),
    );
    set.insert(
        MOD_PROFILE_SCHEMA_FILE,
        titled(
            type_schema::<ModProfile>(),
            "PSIV mod_profile.json",
            "`saves/mods/<profile>/mod_profile.json`: the packs a modded save folder was written with.",
        ),
    );
    set.insert(
        MOD_STATE_SCHEMA_FILE,
        titled(
            kit_state::mod_state_schema(),
            "PSIV slot_N.mod_state.json",
            "`saves/mods/<profile>/slot_N.mod_state.json`: per-slot mod-namespaced flags, counters, and versioned module state kept beside retail `.sram`.",
        ),
    );
    set.insert(
        SCENE_SCHEMA_FILE,
        titled(
            type_schema::<crate::DataSceneProgram>(),
            "PSIV scene program",
            "`scenes/*.json` in an overlay: one scene program.",
        ),
    );
    set
}

/// Every published schema by its path under the schema root, as the
/// pretty JSON text written there.
#[must_use]
pub fn generate_mod_schemas() -> BTreeMap<String, String> {
    mod_schema_set().render()
}

fn type_schema<T: JsonSchema>() -> Value {
    SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

fn titled(mut schema: Value, title: &str, description: &str) -> Value {
    if let Some(object) = schema.as_object_mut() {
        object.insert("$schema".to_owned(), json!(DRAFT_2020_12));
        object.insert("title".to_owned(), json!(title));
        object.insert("description".to_owned(), json!(description));
    }
    schema
}

/// Every non-hidden `*.schema.json` under `dir`, by its path there.
///
/// Uses [`kit_pack::DirectorySource::list`], which refuses symlinks and skips
/// dot-prefixed entries so unrelated hidden directories (such as `.backup/`)
/// are never pruned or flagged as stale schemas.
fn existing(dir: &Path) -> Result<BTreeSet<String>, ModError> {
    let files = kit_pack::DirectorySource::new(dir)
        .list()
        .map_err(|e| ModError::new("schema", dir.display().to_string(), e.to_string()))?;
    Ok(files
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .filter(|p| p.ends_with(".schema.json"))
        .collect())
}

/// Writes every schema under `out_dir` and removes non-hidden `*.schema.json`
/// files no schema owns any more.
///
/// Writes all current schemas before pruning stale files so a write failure
/// never deletes previously committed schemas, and leaves hidden directories
/// untouched.
///
/// # Errors
///
/// A file could not be listed, removed or written.
pub fn write_mod_schemas(out_dir: &Path) -> Result<Vec<String>, ModError> {
    let schemas = generate_mod_schemas();
    let fail = |rel: &str, e: std::io::Error| ModError::new("schema", rel, e.to_string());
    fs::create_dir_all(out_dir).map_err(|e| fail(&out_dir.display().to_string(), e))?;
    let prior = existing(out_dir)?;
    for (rel, body) in &schemas {
        let target = out_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| fail(rel, e))?;
        }
        fs::write(&target, body).map_err(|e| fail(rel, e))?;
    }
    let expected: BTreeSet<String> = schemas.keys().cloned().collect();
    for stale in prior.difference(&expected) {
        fs::remove_file(out_dir.join(stale)).map_err(|e| fail(stale, e))?;
    }
    Ok(schemas.into_keys().collect())
}

/// Checks that `dir` holds exactly the generated non-hidden schemas.
///
/// # Errors
///
/// Every missing, drifted, or stale file.
pub fn check_mod_schemas(dir: &Path) -> Result<(), Vec<String>> {
    let regenerate = "regenerate with `psiv-pack mod schema docs/schemas`";
    let expected = generate_mod_schemas();
    let found = existing(dir).map_err(|e| vec![e.to_string()])?;
    let mut problems = Vec::new();
    for (rel, body) in &expected {
        match fs::read_to_string(dir.join(rel)) {
            Ok(actual) if actual == *body => {}
            Ok(_) => problems.push(format!("out-of-date schema `{rel}` ({regenerate})")),
            Err(_) => problems.push(format!("missing schema `{rel}` ({regenerate})")),
        }
    }
    for rel in found.iter().filter(|rel| !expected.contains_key(*rel)) {
        problems.push(format!("stale schema `{rel}` no type owns ({regenerate})"));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_and_check_prune_visible_stale_schemas_but_leave_hidden_dirs_untouched() {
        let dir = psiv_testkit::scratch_dir("schema-gen-hidden");
        let hidden = dir.join(".backup");
        fs::create_dir_all(&hidden).unwrap();
        let hidden_file = hidden.join("custom.schema.json");
        fs::write(&hidden_file, b"{\"keep\":true}\n").unwrap();

        let patches_dir = dir.join("patches");
        fs::create_dir_all(&patches_dir).unwrap();
        let stale_file = patches_dir.join("stale.schema.json");
        fs::write(&stale_file, b"{}\n").unwrap();

        write_mod_schemas(&dir).unwrap();
        assert!(!stale_file.exists(), "visible stale schema must be pruned");
        assert!(
            hidden_file.is_file(),
            "hidden directory schema must not be deleted"
        );
        assert_eq!(check_mod_schemas(&dir), Ok(()));
    }
}
